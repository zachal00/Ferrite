use super::{Ferrite, PROFILE, ServoShellWindow, UserInterfaceCommand, valid_page};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use url::Url;

const ITEMS: &[(&str, &str)] = &[
    ("Cloud files", ""),
    ("Code & console", ""),
    ("Drive", "https://drive.google.com/"),
    ("Keep", "https://keep.google.com/"),
    ("Mail", ""),
    ("Photos", "https://photos.google.com/"),
    ("Downloads", ""),
    ("Documents", ""),
    ("Media", ""),
    ("Page source", ""),
    ("OneDrive", "https://onedrive.live.com/"),
    ("Dropbox", "https://www.dropbox.com/home"),
    ("iCloud", "https://www.icloud.com/iclouddrive/"),
    ("Box", "https://app.box.com/"),
];

#[derive(Default)]
pub(in crate::desktop) struct Sidebar {
    pub(in crate::desktop) open: bool,
    edit: bool,
    panel: String,
    page: Option<(servo::WebViewId, String)>,
    result: Option<Receiver<String>>,
    source: String,
    media: Vec<(String, Url, bool)>,
    document: Document,
    cloud: Cloud,
    editor: Editor,
}

enum Preview {
    Text(String),
    Image(egui::ColorImage),
    Error,
}

#[derive(Default)]
struct Document {
    file: PathBuf,
    page: usize,
    pending: Option<Receiver<Preview>>,
    texture: Option<egui::TextureHandle>,
    text: String,
    zoom: f32,
}

fn render(path: PathBuf, page: usize) -> Option<Preview> {
    let python = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.venv")
        .join(if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        });
    let mut cmd = std::process::Command::new(python);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd
        .args(["-I", "-c", include_str!("preview.py")])
        .arg(&path)
        .arg(page.to_string())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    if path.extension()?.eq_ignore_ascii_case("pdf") {
        let rgba = image::load_from_memory(&out.stdout).ok()?.into_rgba8();
        Some(Preview::Image(egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        )))
    } else {
        Some(Preview::Text(String::from_utf8(out.stdout).ok()?))
    }
}

impl Document {
    fn load(&mut self, ui: &egui::Ui, page: usize) {
        self.page = page;
        self.text.clear();
        self.texture = None;
        let path = self.file.clone();
        let ctx = ui.ctx().clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(render(path, page).unwrap_or(Preview::Error));
            ctx.request_repaint();
        });
    }
    fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Preview::Text(text)) => self.text = text,
                Ok(Preview::Image(img)) => {
                    self.texture = Some(ui.ctx().load_texture("PDF", img, Default::default()))
                },
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    return;
                },
                _ => self.text =
                    "Page unavailable. Check the page number, file, size or Poppler installation."
                        .into(),
            }
            self.pending = None;
        }
        if ui.button("Open file…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter(
                    "Documents",
                    &["pdf", "docx", "odt", "txt", "md", "csv", "log"],
                )
                .pick_file()
        {
            self.file = path;
            self.zoom = 1.;
            self.load(ui, 1);
        }
        ui.small("Local or synced files · PDF pages and document text");
        if let Some(name) = self.file.file_name() {
            ui.strong(name.to_string_lossy().as_ref());
            if self
                .file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.page > 1, egui::Button::new("Previous"))
                        .clicked()
                    {
                        self.load(ui, self.page - 1);
                    }
                    ui.label(format!("Page {}", self.page));
                    if ui.button("Next").clicked() {
                        self.load(ui, self.page + 1);
                    }
                    ui.add(egui::Slider::new(&mut self.zoom, 0.5..=3.).text("Zoom"));
                });
            }
            if ui.button("Close file").clicked() {
                *self = Self::default();
                return;
            }
            egui::ScrollArea::both().id_salt("file").show(ui, |ui| {
                if let Some(tex) = &self.texture {
                    let size = tex.resolution_vec2();
                    ui.image((tex.id(), size * (ui.available_width() / size.x) * self.zoom));
                } else {
                    ui.add(egui::Label::new(&self.text).wrap().selectable(true));
                }
            });
        }
    }
}

const SCAN: &str = r#"(()=>{
 const links=[],seen=new Set();
 for(const element of document.querySelectorAll('img,video,video source')){
   const url=element.currentSrc || element.src;
   if(!url || url.length>8192 || !/^https?:\/\//i.test(url) || seen.has(url))continue;
   seen.add(url);
   links.push([element.tagName==='IMG'?'Image':'Video',url]);
   if(links.length===100)break;
 }
 return JSON.stringify(links);
})()"#;

impl Sidebar {
    fn inspect(&mut self, ui: &mut egui::Ui, window: &ServoShellWindow) {
        let Some(view) = window.active_webview() else {
            return;
        };
        let Some(url) = view
            .url()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
        else {
            self.page = None;
            self.media.clear();
            self.source.clear();
            self.result = None;
            ui.label("Open a website first.");
            return;
        };
        let page = (view.id(), url.to_string());
        let media = self.panel == "Media";
        if ui.button("Refresh").clicked() || self.page.as_ref() != Some(&page) {
            self.page = Some(page);
            self.media.clear();
            self.source.clear();
            let (tx, rx) = mpsc::channel();
            self.result = Some(rx);
            let ctx = ui.ctx().clone();
            view.evaluate_javascript(
                if media {
                    SCAN
                } else {
                    "document.documentElement.outerHTML.slice(0,500000)"
                },
                move |value| {
                    let _ = tx.send(match value {
                        Ok(servo::JSValue::String(text)) => text,
                        _ => String::new(),
                    });
                    ctx.request_repaint();
                },
            );
        }
        if let Some(rx) = &self.result {
            let text = match rx.try_recv() {
                Ok(s) => s,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    return;
                },
                _ => String::new(),
            };
            self.result = None;
            if media {
                if text.len() <= 1_000_000
                    && let Ok(items) = serde_json::from_str::<Vec<(String, String)>>(&text)
                {
                    for (kind, raw) in items.into_iter().take(100) {
                        if matches!(kind.as_str(), "Image" | "Video")
                            && raw.len() <= 8192
                            && let Some(url) = valid_page(&raw)
                        {
                            self.media.push((kind, url, false));
                        }
                    }
                }
            } else {
                self.source = text.chars().take(500000).collect();
            }
        }
        if !media {
            ui.small("Live HTML · first 500,000 characters");
            if ui.button("Edit a copy").clicked() && self.editor.discard() {
                self.editor.replace(self.source.clone(), None);
                self.panel = "Code & console".into();
            }
            if ui.button("Copy HTML").clicked() {
                ui.ctx().copy_text(self.source.clone());
            }
            egui::ScrollArea::both().show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(&self.source).monospace())
                        .selectable(true)
                        .wrap(),
                );
            });
        }
    }
}

impl Ferrite {
    pub(in crate::desktop) fn sidebar(
        &mut self,
        ctx: &mut egui::Ui,
        window: &ServoShellWindow,
        mail: &mut bool,
    ) -> f32 {
        let wide = !self.side.panel.is_empty();
        let width = if wide {
            (ctx.available_rect_before_wrap().width() * 0.55).min(740.)
        } else {
            164.
        };
        let response = egui::Panel::right("grove_sidebar")
            .exact_size(width)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if wide && ui.button("Back").clicked() {
                        self.side.panel.clear();
                        self.side.page = None;
                        self.side.source.clear();
                        self.side.media.clear();
                        self.side.result = None;
                    }
                    ui.strong(if self.side.panel.is_empty() {
                        "Widgets"
                    } else {
                        self.side.panel.as_str()
                    });
                    if !wide
                        && ui
                            .button(if self.side.edit { "Done" } else { "Edit" })
                            .clicked()
                    {
                        self.side.edit = !self.side.edit;
                    }
                    if ui.button("×").clicked() {
                        self.side.open = false;
                    }
                });
                ui.separator();
                match self.side.panel.as_str() {
                    "Cloud files" => self.side.cloud.update(ui),
                    "Code & console" => self.side.editor.show(ui, window),
                    "Documents" => self.side.document.show(ui),
                    "Page source" => self.side.inspect(ui, window),
                    "Media" => {
                        self.side.inspect(ui, window);
                        ui.small(
                            "Up to 100 direct links. Protected streams and blob URLs are excluded.",
                        );
                        let count = self.side.media.iter().filter(|item| item.2).count();
                        if ui
                            .add_enabled(
                                count > 0,
                                egui::Button::new(format!("Add {count} to Downloads")),
                            )
                            .clicked()
                        {
                            for (_, url, selected) in &mut self.side.media {
                                if *selected && !self.source.lines().any(|s| s == url.as_str()) {
                                    if !self.source.is_empty() {
                                        self.source.push('\n');
                                    }
                                    self.source.push_str(url.as_str());
                                }
                                *selected = false;
                            }
                            self.section = 2;
                            self.open = true;
                            *mail = false;
                            self.side.open = false;
                        }
                        if self.side.result.is_none() && self.side.media.is_empty() {
                            ui.label("No direct media links found.");
                        }
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for (kind, url, selected) in &mut self.side.media {
                                ui.checkbox(
                                    selected,
                                    format!("{kind} · {}", url.host_str().unwrap_or_default()),
                                );
                                ui.add(egui::Label::new(url.as_str()).truncate())
                                    .on_hover_text(url.as_str());
                            }
                        });
                    },
                    _ => {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            PROFILE.with_borrow_mut(|p| {
                                for &(name, link) in ITEMS {
                                    let mut enabled = p.data["sidebar"][name] != false;
                                    let cloud = matches!(
                                        name,
                                        "Drive" | "OneDrive" | "Dropbox" | "iCloud" | "Box"
                                    );
                                    let folder =
                                        p.data["cloudFolders"][name].as_str().map(PathBuf::from);
                                    if self.side.edit {
                                        if ui.checkbox(&mut enabled, name).changed() {
                                            p.data["sidebar"][name] = serde_json::json!(enabled);
                                            p.save();
                                        }
                                        if cloud {
                                            if ui.small_button("Link synced folder…").clicked()
                                                && let Some(path) = rfd::FileDialog::new()
                                                    .set_title(format!(
                                                        "Choose your {name} sync folder"
                                                    ))
                                                    .pick_folder()
                                            {
                                                p.data["cloudFolders"][name] =
                                                    serde_json::json!(path);
                                                p.save();
                                            }
                                            if let Some(path) = &folder
                                                && ui
                                                    .small_button("Unlink folder")
                                                    .on_hover_text(path.display().to_string())
                                                    .clicked()
                                            {
                                                p.data["cloudFolders"][name] =
                                                    serde_json::Value::Null;
                                                p.save();
                                            }
                                        }
                                    } else if enabled
                                        && ui
                                            .add_sized(
                                                [ui.available_width(), 32.],
                                                egui::Button::new(name),
                                            )
                                            .clicked()
                                    {
                                        if !link.is_empty() {
                                            window.queue_user_interface_command(
                                                UserInterfaceCommand::OpenPage(
                                                    Url::parse(link).unwrap(),
                                                ),
                                            );
                                        } else if name == "Mail" {
                                            self.open = false;
                                            *mail = true;
                                        } else if name == "Downloads" {
                                            *mail = false;
                                            self.section = 2;
                                            self.open = true;
                                        } else {
                                            *mail = false;
                                            self.open = false;
                                            self.side.panel = name.into();
                                            self.side.page = None;
                                        }
                                    }
                                    if cloud
                                        && enabled
                                        && !self.side.edit
                                        && let Some(dir) = folder
                                        && ui
                                            .small_button(format!("Open {name} file…"))
                                            .on_hover_text(dir.display().to_string())
                                            .clicked()
                                        && let Some(file) = rfd::FileDialog::new()
                                            .set_directory(dir)
                                            .add_filter(
                                                "Documents",
                                                &["pdf", "docx", "odt", "txt", "md", "csv", "log"],
                                            )
                                            .pick_file()
                                    {
                                        self.side.panel = "Documents".into();
                                        self.side.document.file = file;
                                        self.side.document.zoom = 1.;
                                        self.side.document.load(ui, 1);
                                        *mail = false;
                                        self.open = false;
                                    }
                                }
                            });
                        });
                    },
                }
            });
        response.response.rect.min.x
    }
}

use crate::desktop::mail;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Cloud {
    microsoft: bool,
    token: String,
    device: String,
    code: String,
    poll: Option<Instant>,
    interval: u64,
    pending: Option<Receiver<Value>>,
    folders: Vec<(String, String)>,
    items: Vec<Value>,
    cursor: String,
    status: String,
    filter: String,
}

impl Cloud {
    fn send(&mut self, ui: &egui::Ui, mut body: Value) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.status.clear();
        body["provider"] = json!(if self.microsoft { "OneDrive" } else { "Drive" });
        body["secret"] = json!(if body["op"] == "poll" {
            &self.device
        } else {
            &self.token
        });
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let result = mail::transport(body)
                .unwrap_or_else(|| json!({"error":"Storage helper unavailable."}));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    fn list(&mut self, ui: &egui::Ui, more: bool) {
        if !more {
            self.items.clear();
            self.cursor.clear();
            self.filter.clear();
        }
        self.send(
            ui,
            json!({"op":"list","folder":self.folders.last().map(|f|&f.0),"cursor":self.cursor}),
        );
    }
    fn update(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &self.pending
            && let Ok(mut res) = rx.try_recv()
        {
            self.pending = None;
            if let Some(e) = res["error"].as_str() {
                self.status = e.into();
                self.device.clear();
                self.code.clear();
            } else if let Some(token) = res["token"].as_str() {
                self.token = token.into();
                self.device.clear();
                self.code.clear();
                self.list(ui, false);
            } else if let Some(items) = res["items"].as_array_mut() {
                self.items.append(items);
                self.cursor = res["next"].as_str().unwrap_or_default().into();
            } else if res["saved"] == true {
                self.status = "File saved.".into();
            } else if res["pending"] == true || res["device"].is_string() {
                if let Some(device) = res["device"].as_str() {
                    self.device = device.into();
                    self.code = res["code"].as_str().unwrap_or_default().into();
                    self.interval = res["interval"].as_u64().unwrap_or(5).clamp(5, 60);
                }
                self.poll = Some(Instant::now() + Duration::from_secs(self.interval));
            }
        }
        if let Some(t) = self.poll {
            if Instant::now() >= t {
                self.poll = None;
                self.send(ui, json!({"op":"poll"}));
            } else {
                ui.ctx()
                    .request_repaint_after(t.saturating_duration_since(Instant::now()));
            }
        }
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        if self.token.is_empty() && self.pending.is_none() && self.device.is_empty() {
            ui.label("Read-only access to folders and downloads. Sign in with the provider.");
            ui.horizontal_wrapped(|ui| {
                for (name, ms) in [("Google Drive", false), ("OneDrive", true)] {
                    if ui.button(name).clicked() {
                        self.microsoft = ms;
                        self.send(ui, json!({"op":"login"}));
                    }
                }
            });
            return;
        }
        if !self.code.is_empty() {
            mail::provider_link(
                ui,
                "Sign in at Microsoft",
                "https://microsoft.com/devicelogin",
            );
            ui.monospace(&self.code);
        }
        if self.pending.is_some() {
            ui.spinner();
            return;
        }
        if ui.button("Disconnect").clicked() {
            *self = Self::default();
            return;
        }
        if self.token.is_empty() {
            return;
        }
        ui.heading(
            self.folders
                .last()
                .map(|v| v.1.as_str())
                .unwrap_or(if self.microsoft {
                    "OneDrive"
                } else {
                    "My Drive"
                }),
        );
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.folders.is_empty(), egui::Button::new("Up"))
                .clicked()
            {
                self.folders.pop();
                self.list(ui, false);
            }
            if ui.button("Refresh").clicked() {
                self.list(ui, false);
            }
        });
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter loaded files"));
        let filter = self.filter.to_lowercase();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for i in 0..self.items.len() {
                let item = &self.items[i];
                let name = item["name"].as_str().unwrap_or("Untitled");
                if !name.to_lowercase().contains(&filter) {
                    continue;
                }
                if item["folder"] == true {
                    if ui.button(format!("Folder   {name}")).clicked() {
                        self.folders
                            .push((item["id"].as_str().unwrap_or_default().into(), name.into()));
                        self.list(ui, false);
                        return;
                    }
                } else {
                    let pdf = item["pdf"] == true;
                    ui.label(name);
                    if ui
                        .button(if pdf { "Export PDF" } else { "Save a copy" })
                        .clicked()
                    {
                        let mut filename: String = name
                            .chars()
                            .map(|c| {
                                if c.is_control() || "<>:/\\|?*\"".contains(c) {
                                    '_'
                                } else {
                                    c
                                }
                            })
                            .collect();
                        if pdf {
                            filename.push_str(".pdf");
                        }
                        if let Some(path) =
                            rfd::FileDialog::new().set_file_name(filename).save_file()
                        {
                            self.send(
                                ui,
                                json!({"op":"download","path":path,"id":item["id"],"pdf":pdf}),
                            );
                            return;
                        }
                    }
                }
                ui.separator();
            }
            if !self.cursor.is_empty() && ui.button("Load more").clicked() {
                self.list(ui, true);
            }
        });
    }
}
#[derive(Default)]
struct Editor {
    file: Option<PathBuf>,
    original: String,
    text: String,
    message: String,
    console: Console,
}

impl Editor {
    fn replace(&mut self, text: String, file: Option<PathBuf>) {
        self.message.clear();
        self.original = if file.is_some() {
            text.clone()
        } else {
            String::new()
        };
        self.file = file;
        self.text = text;
    }
    fn discard(&self) -> bool {
        self.original == self.text
            || rfd::MessageDialog::new()
                .set_title("Ferrite editor")
                .set_description("Discard unsaved edits?")
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show()
                == rfd::MessageDialogResult::Ok
    }
    fn save(&mut self, as_copy: bool) -> std::io::Result<()> {
        use std::io::{Error, Write};
        let path = if as_copy || self.file.is_none() {
            let Some(p) = rfd::FileDialog::new()
                .set_file_name("untitled.txt")
                .save_file()
            else {
                return Ok(());
            };
            p
        } else {
            self.file.clone().unwrap()
        };
        if self.file.as_ref() == Some(&path) && std::fs::read_to_string(&path)? != self.original {
            return Err(Error::other(
                "File changed on disk. Save to a different name.",
            ));
        }
        let tmp = path.with_file_name(format!(
            ".grove-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut file = std::fs::File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(self.text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, &path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result?;
        self.file = Some(path);
        self.original = self.text.clone();
        self.message = "Saved".into();
        Ok(())
    }
    fn show(&mut self, ui: &mut egui::Ui, window: &ServoShellWindow) {
        let dirty = self.text != self.original;
        ui.strong(format!(
            "{}{}",
            self.file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or("Untitled".into()),
            if dirty { " *" } else { "" }
        ));
        ui.horizontal_wrapped(|ui| {
            if ui.button("New").clicked() && self.discard() {
                self.replace(String::new(), None);
            }
            if ui.button("Open").clicked()
                && self.discard()
                && let Some(path) = rfd::FileDialog::new().pick_file()
            {
                use std::io::Read;
                let mut text = String::new();
                match std::fs::File::open(&path)
                    .and_then(|f| f.take(2000001).read_to_string(&mut text))
                {
                    Ok(n) if n <= 2000000 && !text.contains('\0') => self.replace(text, Some(path)),
                    _ => self.message = "Open UTF-8 code files up to 2 MB.".into(),
                }
            }
            let save = ui.button("Save").clicked()
                || ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
            let copy = ui.button("Save as").clicked();
            if (save || copy)
                && let Err(e) = self.save(copy)
            {
                self.message = e.to_string();
            }
        });
        ui.small(format!(
            "{} lines · {} bytes   {}",
            self.text.lines().count(),
            self.text.len(),
            self.message
        ));
        let height = (ui.available_height() * 0.47).max(80.);
        egui::ScrollArea::both()
            .id_salt("buffer")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut self.text)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(12),
                    )
                    .changed()
                {
                    self.message.clear();
                }
            });
        ui.separator();
        self.console.show(ui, window, &self.text);
    }
}

#[derive(Default)]
struct Console {
    target: Option<(servo::WebViewId, String)>,
    command: String,
    rows: Vec<(String, String)>,
    pending: Option<Receiver<String>>,
}

impl Console {
    fn show(&mut self, ui: &mut egui::Ui, window: &ServoShellWindow, buffer: &str) {
        ui.strong("JavaScript console");
        let Some((v, url)) = window
            .active_webview()
            .and_then(|v| Some((v.clone(), valid_page(v.url()?.as_str())?)))
        else {
            *self = Self::default();
            ui.small("Open an HTTP or HTTPS tab to run JavaScript.");
            return;
        };
        let target = (v.id(), url.to_string());
        if self.target.as_ref() != Some(&target) {
            *self = Self::default();
            self.target = Some(target);
        }
        ui.small(format!("Runs on {}", url.origin().ascii_serialization()));
        if let Some(rx) = &self.pending
            && let Ok(output) = rx.try_recv()
        {
            if let Some(row) = self.rows.last_mut() {
                row.1 = output;
            }
            self.pending = None;
        }
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.command)
                .font(egui::TextStyle::Monospace)
                .hint_text("JavaScript expression"),
        );
        let mut run = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut all = false;
        ui.horizontal_wrapped(|ui| {
            run |= ui.button("Run").clicked();
            all = ui.button("Run editor as JS").clicked();
            if ui.button("Clear").clicked() {
                self.rows.clear();
                self.pending = None;
            }
        });
        if self.pending.is_none() && (run || all) {
            let cmd = if all { buffer } else { &self.command };
            if !cmd.trim().is_empty()
                && (!all
                    || rfd::MessageDialog::new()
                        .set_title("Run JavaScript")
                        .set_description(format!(
                            "Run the entire editor on {}? Only run code you trust.",
                            url.origin().ascii_serialization()
                        ))
                        .set_buttons(rfd::MessageButtons::OkCancel)
                        .show()
                        == rfd::MessageDialogResult::Ok)
            {
                let script = format!(
                    r#"(()=>{{if(location.href!=={})return "Page changed";try{{const value=(0,eval)({}); try{{return (JSON.stringify(value,null,2)??String(value)).slice(0,20000)}}catch{{return String(value).slice(0,20000)}}}}catch(e){{return String(e).slice(0,20000)}}}})()"#,
                    json!(url.as_str()),
                    json!(cmd)
                );
                let (tx, rx) = mpsc::channel();
                let ctx = ui.ctx().clone();
                self.pending = Some(rx);
                self.rows
                    .push((cmd.chars().take(10000).collect(), "Running…".into()));
                if self.rows.len() > 50 {
                    self.rows.remove(0);
                }
                v.evaluate_javascript(script, move |r| {
                    let _ = tx.send(match r {
                        Ok(servo::JSValue::String(s)) => s,
                        _ => "Script unavailable or interrupted".into(),
                    });
                    ctx.request_repaint();
                });
                if !all {
                    self.command.clear();
                    input.request_focus();
                }
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("results")
            .show(ui, |ui| {
                for (cmd, result) in self.rows.iter().rev() {
                    if ui
                        .link(format!("> {}", cmd.chars().take(100).collect::<String>()))
                        .clicked()
                    {
                        self.command = cmd.clone();
                    }
                    ui.monospace(result);
                }
            });
    }
}
