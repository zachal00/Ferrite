// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[path = "sidebar.rs"]
mod sidebar;
use crate::running_app_state::UserInterfaceCommand;
use crate::window::ServoShellWindow;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

thread_local! {
    static PROFILE: RefCell<Profile> = RefCell::new(Profile::load());
}

struct Profile {
    data: Value,
    path: Option<PathBuf>,
    error: String,
    identity: String,
    vault: Option<std::sync::mpsc::Receiver<Value>>,
    jobs: Vec<Job>,
}

impl Profile {
    fn load() -> Self {
        let mut path = dirs::data_local_dir().map(|d| {
            d.join(if super::desk::work() {
                "Grove/work/profile.json"
            } else {
                "Grove/profile.json"
            })
        });
        let mut data = json!({"bookmarks":[], "history":[], "vertical":false, "remember":true});
        if crate::restricted_session() {
            data["remember"] = json!(false);
            data["reduce_devices"] = json!(true);
            return Self {
                data,
                path: None,
                error: String::new(),
                identity: String::new(), vault: None,
                jobs: Vec::new(),
            };
        }
        if let Some(file) = &path {
            match fs::read(file) {
                Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(v) if v["bookmarks"].is_array() && v["history"].is_array() => data = v,
                    _ => path = None,
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(_) => path = None,
            }
        }
        let error = if path.is_none() {
            "Profile unavailable. Changes are temporary."
        } else {
            ""
        };
        Self {
            data,
            path,
            error: error.into(),
            identity: String::new(), vault: None,
            jobs: Vec::new(),
        }
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let temp = path.with_extension("tmp");
        let result = fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(&temp, self.data.to_string()))
            .and_then(|_| fs::rename(temp, path));
        self.error = result
            .err()
            .map(|e| format!("Could not save Ferrite settings: {e}"))
            .unwrap_or_default();
    }
}

#[derive(Clone)]
struct Job {
    queued: Option<(Url, PathBuf)>,
    name: String,
    status: Arc<Mutex<String>>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

fn download(url: Url, path: PathBuf, job: &Job) -> io::Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(not(windows))]
    let mut cmd = Command::new("curl");
    #[cfg(windows)]
    let mut cmd;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd = Command::new(
            std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
                .join("System32/curl.exe"),
        );
        cmd.creation_flags(0x08000000);
    }
    let mut file = fs::File::create_new(&path)?;
    let result = (|| -> io::Result<()> {
        #[cfg(windows)]
        {
            let mut zone = path.as_os_str().to_owned();
            zone.push(":Zone.Identifier");
            fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
        }
        let mut child = cmd
            .args([
                "-q",
                "--silent",
                "--fail",
                "--location",
                "--proto",
                "=http,https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "15",
                "--speed-limit",
                "1",
                "--speed-time",
                "20",
                "--url",
                url.as_str(),
            ])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stream = child.stdout.take().unwrap();
        let mut buf = [0; 65536];
        let mut total = 0u64;
        let copy = (|| -> io::Result<()> {
            loop {
                let n = stream.read(&mut buf)?;
                if job.cancel.load(Ordering::Relaxed) {
                    return Err(io::Error::other("Cancelled"));
                }
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])?;
                total += n as u64;
                *job.status.lock().unwrap() = format!("{} KB", total / 1024);
            }
            file.flush()
        })();
        if copy.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        copy?;
        if !status.success() {
            return Err(io::Error::other(format!("Download failed ({status})")));
        }
        Ok(())
    })();
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

#[derive(Default)]
pub(super) struct Ferrite {
    pub side: sidebar::Sidebar,
    pub open: bool,
    pub desk: super::desk::Desk,
    parked: Vec<Url>,
    transfer_status: String,
    app_status: String,
    section: usize,
    query: String,
    source: String,
    previous: String,
    message: String,
}

impl Ferrite {
    pub fn vertical(&self) -> bool {
        PROFILE.with_borrow(|p| p.data["vertical"] == true)
    }

    pub fn update(
        &mut self,
        ctx: &mut egui::Ui,
        window: &ServoShellWindow,
        state: &crate::running_app_state::RunningAppState,
    ) {
        let view = window.active_webview();
        let current = view
            .as_ref()
            .and_then(|v| v.url())
            .filter(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty()
                    && u.password().is_none()
            })
            .map(|u| u.to_string())
            .unwrap_or_default();
        let title = view
            .as_ref()
            .and_then(|v| v.page_title())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| current.clone());
        PROFILE.with_borrow_mut(|p| self.draw(ctx, window, current, title, p, state));
    }

    fn draw(
        &mut self,
        ctx: &mut egui::Ui,
        window: &ServoShellWindow,
        current: String,
        title: String,
        p: &mut Profile,
        state: &crate::running_app_state::RunningAppState,
    ) {
        if current != self.previous
            && window.active_webview().is_none_or(|v| {
                matches!(
                    v.load_status(),
                    servo::LoadStatus::Complete | servo::LoadStatus::Stopped
                )
            })
        {
            self.previous = current.clone();
            if !current.is_empty() && p.data["remember"] == true {
                let list = p.data["history"].as_array_mut().unwrap();
                list.retain(|v| v[0] != current);
                list.insert(0, json!([current, title]));
                list.truncate(300);
                p.save();
            }
        }
        p.poll_vault();
        p.pump(ctx.ctx());
        if !self.open {
            return;
        }
        egui::Panel::top("grove_menu").show(ctx,|ui|{
                ui.horizontal_wrapped(|ui|{
                    for (i,name) in ["Bookmarks","History","Downloads","Tabs","Reader","Developer","Apps","Settings"].iter().enumerate(){
                        if ui.selectable_value(&mut self.section,i,*name).clicked(){self.query.clear();}
                    }
                    if ui.button("Close").clicked(){self.open=false}
                });
                ui.separator();
                if !p.error.is_empty(){ui.label(&p.error);}
                egui::ScrollArea::vertical().max_height(330.0).show(ui,|ui|{
                    match self.section {
                        0|1=>{
                            let key=if self.section==0 {"bookmarks"}else{"history"};
                            let list=p.data[key].as_array_mut().unwrap();
                            let mut changed=false;
                            ui.horizontal_wrapped(|ui|{
                                if self.section==0 {
                                    let saved=list.iter().any(|v|v[0]==current);
                                    if ui.add_enabled(!current.is_empty() && !saved,egui::Button::new(if saved {"Saved"}else{"Bookmark this page"})).clicked(){
                                        list.insert(0,json!([current,title]));
                                        changed=true;
                                    }
                                }
                                ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Filter by title or address"));
                            });
                            if list.is_empty(){ui.label(format!("No {key} yet."));}
                            let filter=self.query.to_lowercase();
                            let mut remove=None;
                            for (i,v) in list.iter().enumerate(){
                                let url=v[0].as_str().unwrap_or_default();
                                let label=v[1].as_str().unwrap_or(url);
                                if !filter.is_empty() && !format!("{label} {url}").to_lowercase().contains(&filter){continue}
                                ui.horizontal(|ui|{
                                    if ui.small_button("Remove").clicked(){remove=Some(i);}
                                    if ui.add(egui::Button::new(label).truncate().frame(false)).on_hover_text(url).clicked(){
                                        window.queue_user_interface_command(UserInterfaceCommand::Go(url.into()));
                                        self.open=false;
                                    }
                                });
                            }
                            if let Some(i)=remove{list.remove(i);changed=true;}
                            if changed {p.save();}
                        },
                        6=>self.apps(ui,p,&current),
                        2=>self.downloads_ui(ui,p,&current),3=>{self.desk.workspace(ui,window,state); self.transfer(ui,p,window);self.park(ui,window);if ui.button("Floating video window").on_hover_text("Mini player for pages with a video element").clicked(){self.desk.mini(window);self.open=false;}},4|5=>self.desk.tools(ui,window,self.section==5),
                        _=>{
                            ui.horizontal_wrapped(|ui|{
                                if ui.add_enabled(p.vault.is_none(),egui::Button::new(if p.vault.is_some(){"Accounts open"}else{"Accounts, import and encrypted vault"})).clicked(){
                                    if let Err(e)=p.open_vault(ui.ctx().clone()){p.error=e.to_string();}
                                }
                                if !p.identity.is_empty() { ui.label(format!("Signed in as {}",p.identity)); } ui.small("Local browser profile remains unencrypted.");
                            });
                            let mut dirty=false;
                            ui.horizontal_wrapped(|ui|{
                                ui.strong("Search");
                                let mut index=ENGINE.load(Ordering::Relaxed);
                                egui::ComboBox::from_id_salt("engine").selected_text(SEARCH[index].0).show_ui(ui,|ui|{
                                    for (i,(name,_)) in SEARCH.iter().enumerate(){
                                        if ui.selectable_value(&mut index,i,*name).changed(){
                                            ENGINE.store(i,Ordering::Relaxed);
                                            p.data["engine"]=json!(name);
                                            dirty=true;
                                        }
                                    }
                                });
                                ui.small("Address bar and new tabs");
                            });
                            ui.separator();
                            let mut light=light();
                            if ui.checkbox(&mut light,"Light toolbar and menus").changed(){
                                LIGHT.store(light,Ordering::Relaxed);p.data["light"]=json!(light);dirty=true;
                            }
                            ui.collapsing("Website and file protection",|ui|{
                                ui.label(format!("{} locally blocked domains. Import a trusted domains or hosts file to replace this list.",p.data["blocked_hosts"].as_array().map_or(0,Vec::len)));
                                if ui.button("Import domain list").clicked() && let Some(file)=rfd::FileDialog::new().pick_file(){
                                    match super::safety::read_list(&file){
                                        Ok(list)=>{p.data["blocked_hosts"]=json!(list);super::safety::configure(&p.data);dirty=true;}
                                        Err(e)=>p.error=e.to_string(),
                                    }
                                }
                                if ui.button("Clear local block list").clicked(){p.data["blocked_hosts"]=json!([]);super::safety::configure(&p.data);dirty=true;}
                                #[cfg(windows)]{
                                    let mut scan=p.data["scan"]!=false;
                                    if ui.checkbox(&mut scan,"Scan direct downloads with Windows Defender").changed(){p.data["scan"]=json!(scan);dirty=true;}
                                }
                            });
                            let mut devices=p.data["reduce_devices"]==true;
                            if ui.checkbox(&mut devices,"Limit device APIs on restart (gamepad, Bluetooth, WebGPU, WebXR, WebRTC, WebGL2)").changed(){p.data["reduce_devices"]=json!(devices);dirty=true;}
                            let mut cookies=p.data["block_cookies"]!=false;
                            if ui.checkbox(&mut cookies,"Block cross-site HTTP cookies").changed(){
                                servo::block_cross_site_cookies(cookies);
                                p.data["block_cookies"]=json!(cookies);dirty=true;
                            }
                            let mut strict=STRICT.load(Ordering::Relaxed);
                            if ui.checkbox(&mut strict,"Strict mode: block web resources from other hosts").changed(){
                                STRICT.store(strict,Ordering::Relaxed);p.data["strict"]=json!(strict);dirty=true;
                            }
                            ui.small("Strict mode may break logins, images and video. Windows content sandbox unavailable in this build.");
                            ui.horizontal_wrapped(|ui|{
                                if ui.button("Clear cookies and sign out of sites").clicked(){state.servo.site_data_manager().clear_cookies(None);}
                                if ui.button("Clear web cache").clicked(){state.servo.network_manager().clear_cache();}
                                if ui.button("Windows passkeys").clicked(){let _=std::process::Command::new("explorer.exe").arg("ms-settings:passkeys").spawn();}
                            });
                            let mut shield=SHIELD.load(Ordering::Relaxed);
                            if ui.checkbox(&mut shield,"Block known ad and tracking domains").changed(){
                                SHIELD.store(shield,Ordering::Relaxed);
                                p.data["block_ads"]=json!(shield);
                                dirty=true;
                            }
                            ui.small(format!("{} requests blocked this session. Reload open pages after changing this setting.",BLOCKED.load(Ordering::Relaxed)));
                            ui.separator();
                            #[cfg(windows)]
                            ui.horizontal_wrapped(|ui|{
                                ui.strong("Windows VPN");
                                if ui.button("Connect or disconnect").clicked(){
                                    let _=std::process::Command::new("rasphone.exe").spawn();
                                }
                                if ui.button("Manage profiles").clicked(){
                                    let _=std::process::Command::new("explorer.exe").arg("ms-settings:network-vpn").spawn();
                                }
                                ui.small("Uses your Windows provider and routing settings.");
                            });
                            ui.separator();

                            for (key,label) in [("vertical","Use vertical tabs"),("remember","Remember recent pages on this device")]{
                                let mut on=p.data[key]==true;
                                if ui.checkbox(&mut on,label).changed(){p.data[key]=json!(on);dirty=true;}
                            }
                            ui.label("History keeps up to 300 recent addresses. Turning it off does not clear existing entries or cookies.");
                            if ui.button("Clear Ferrite history").clicked(){p.data["history"]=json!([]);dirty=true;}
                            ui.horizontal_wrapped(|ui|{
                                ui.label("Reader shortcut");
                                for (n,name) in ["Ctrl+Shift+R","Ctrl+Shift+J","Ctrl+Shift+B"].iter().enumerate(){
                                    if ui.selectable_label(p.data["hotkey"].as_u64().unwrap_or(0)==n as u64,*name).clicked(){
                                        p.data["hotkey"]=json!(n);dirty=true;
                                    }
                                }
                            });
                            ui.collapsing("Advanced",|ui|{
                                ui.label("User scripts can read and change pages. Only load a trusted directory. Starts a separate window.");
                                if ui.button("Launch with local user scripts").clicked() && let Some(dir)=rfd::FileDialog::new().pick_folder() && let Ok(exe)=std::env::current_exe(){
                                    let _=std::process::Command::new(exe).arg("--userscripts").arg(dir).arg("servo:newtab").spawn();
                                }
                                let mut enabled=state.experimental_preferences_enabled();
                                if ui.checkbox(&mut enabled,"Experimental Servo features (reloads tabs)").changed(){
                                    state.set_experimental_preferences_enabled(enabled);
                                    window.queue_user_interface_command(UserInterfaceCommand::ReloadAll);
                                }
                            });
                            if dirty{p.save();}
                        }
                    }
                });
            });
    }
}

const SEARCH: [(&str, &str); 5] = [
    ("DuckDuckGo", "https://duckduckgo.com/html/"),
    ("Google", "https://www.google.com/search"),
    ("Bing", "https://www.bing.com/search"),
    ("Brave", "https://search.brave.com/search"),
    ("Ecosia", "https://www.ecosia.org/search"),
];
static ENGINE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SHIELD: AtomicBool = AtomicBool::new(true);
static BLOCKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn init_preferences(preferences: &mut servo::Preferences) {
    PROFILE.with_borrow(|p| {
        let index = SEARCH
            .iter()
            .position(|(name, _)| p.data["engine"] == *name)
            .unwrap_or(0);
        super::safety::configure(&p.data);
        ENGINE.store(index, Ordering::Relaxed);
        if p.data["reduce_devices"] == true {
            preferences.dom_bluetooth_enabled = false;
            preferences.dom_gamepad_enabled = false;
            preferences.dom_webgpu_enabled = false;
            preferences.dom_webxr_enabled = false;
            preferences.dom_webrtc_enabled = false;
            preferences.dom_webgl2_enabled = false;
        }
        if crate::restricted_session() {
            preferences.devtools_server_enabled = false;
            preferences.dom_serviceworker_enabled = false;
            preferences.js_baseline_interpreter_enabled = false;
            preferences.js_baseline_jit_enabled = false;
            preferences.js_ion_enabled = false;
            preferences.js_asmjs_enabled = false;
        } else if std::env::var_os("GROVE_APP").is_some() {
            preferences.dom_serviceworker_enabled = true;
        }
        servo::block_cross_site_cookies(p.data["block_cookies"] != false);
        STRICT.store(p.data["strict"] == true, Ordering::Relaxed);
        LIGHT.store(p.data["light"] != false, Ordering::Relaxed);
        SHIELD.store(p.data["block_ads"] != false, Ordering::Relaxed);
    });
}

pub(crate) fn search_engine() -> (&'static str, &'static str) {
    SEARCH[ENGINE.load(Ordering::Relaxed)]
}

fn ad_host(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    [
        "google-analytics.com",
        "analytics.google.com",
        "connect.facebook.net",
        "hotjar.com",
        "clarity.ms",
        "mixpanel.com",
        "segment.io",
        "fingerprintjs.com",
        "fpjs.io",
        "fullstory.com",
        "mouseflow.com",
        "doubleclick.net",
        "googlesyndication.com",
        "googleadservices.com",
        "adservice.google.com",
        "adnxs.com",
        "amazon-adsystem.com",
        "adsrvr.org",
        "criteo.com",
        "criteo.net",
        "rubiconproject.com",
        "pubmatic.com",
        "openx.net",
        "taboola.com",
        "outbrain.com",
        "smartadserver.com",
        "moatads.com",
        "adform.net",
        "casalemedia.com",
        "scorecardresearch.com",
        "ads.yahoo.com",
        "ads.twitter.com",
        "ads.linkedin.com",
        "advertising.com",
        "media.net",
        "bidswitch.net",
        "adsystem.com",
        "yieldmo.com",
        "teads.tv",
        "adroll.com",
        "lijit.com",
        "quantserve.com",
        "serving-sys.com",
        "ad.doubleclick.net",
    ]
    .iter()
    .any(|domain| {
        host == *domain
            || host
                .strip_suffix(*domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub(crate) fn filter(view: servo::WebView, load: servo::WebResourceLoad) {
    let req = load.request();
    if crate::restricted_session() && !allowed(req.url.as_str()) {
        let denied=servo::WebResourceResponse::new(req.url.clone().into_url());
        load.intercept(denied)
            .cancel();
        return;
    }
    super::desk::record(view.id(), || {
        format!(
            "{} {}{}",
            req.method,
            req.url.host_str().unwrap_or(""),
            req.url.path()
        )
    });
    if matches!(req.url.scheme(), "http" | "https")
        && (req.url.host_str().is_some_and(super::safety::blocked)
            || !req.url.clone().into_url().username().is_empty()
            || req.url.clone().into_url().password().is_some())
    {
        let mut response = servo::WebResourceResponse::new(req.url.clone().into_url());
        if req.is_for_main_frame {
            response
                .headers
                .insert("content-type", "text/html; charset=utf-8".parse().unwrap());
            response.headers.insert(
                "content-security-policy",
                "default-src 'none'; style-src 'unsafe-inline'"
                    .parse()
                    .unwrap(),
            );
            response
                .headers
                .insert("cache-control", "no-store".parse().unwrap());
            let mut blocked = load.intercept(response);
            blocked.send_body_data(b"<!doctype html><title>Blocked by Ferrite</title><body style='margin:15% auto;max-width:540px;background:#0b3429;color:#f2f7ed;font:18px system-ui'><h1>Ferrite blocked this page</h1><p>The address contains embedded credentials or matches your local block list. Check the address and use Back to leave this page.</p></body>".to_vec());
            blocked.finish();
        } else {
            load.intercept(response).cancel();
        }
        BLOCKED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if (SHIELD.load(Ordering::Relaxed) && req.url.host_str().is_some_and(ad_host)
        || STRICT.load(Ordering::Relaxed)
            && view.url().is_some_and(|page| {
                matches!(page.scheme(), "http" | "https") && page.host_str() != req.url.host_str()
            }))
        && !req.is_for_main_frame
        && matches!(req.url.scheme(), "http" | "https")
    {
        let response = servo::WebResourceResponse::new(req.url.clone().into_url());
        log::debug!("Ferrite blocked an advertising request");
        BLOCKED.fetch_add(1, Ordering::Relaxed);
        load.intercept(response).cancel();
    }
}

fn filename(url: &Url) -> String {
    let raw = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("");
    let safe: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .take(150)
        .collect();
    let name = safe.trim_matches('.');
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if name.is_empty()
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.starts_with("COM")
        || stem.starts_with("LPT")
    {
        "download.bin".into()
    } else {
        name.into()
    }
}

fn links(text: &str) -> Result<Vec<Url>, String> {
    let mut items = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let error = || format!("Check link on line {}.", i + 1);
        let url = Url::parse(line).map_err(|_| error())?;
        let magnet = url.scheme() == "magnet"
            && url.query_pairs().any(|(k, v)| {
                k == "xt" && (v.starts_with("urn:btih:") || v.starts_with("urn:btmh:"))
            });
        if !(magnet
            || matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none())
        {
            return Err(error());
        }
        if !items.contains(&url) {
            items.push(url);
        }
        if items.len() > 100 {
            return Err("Use up to 100 links per batch.".into());
        }
    }
    if items.is_empty() {
        return Err("Paste one or more links first.".into());
    }
    Ok(items)
}

fn torrent(input: &std::ffi::OsStr) -> io::Result<()> {
    let root = dirs::home_dir()
        .ok_or_else(|| io::Error::other("No user folder"))?
        .join("AppData/Local/rustyfiles-addons/hyperdownload");
    let program = fs::read_dir(root)?
        .flatten()
        .map(|entry| entry.path().join("hyperdownload.exe"))
        .filter(|p| p.is_file())
        .max()
        .ok_or_else(|| io::Error::other("Install HyperDownload in rustyfiles."))?;
    std::process::Command::new(program).arg(input).spawn()?;
    Ok(())
}

impl Profile {
    fn enqueue(&mut self, url: Url, path: PathBuf) {
        self.jobs.push(Job {
            name: path.display().to_string(),
            status: Arc::new(Mutex::new("Queued".into())),
            done: Arc::default(),
            cancel: Arc::default(),
            queued: Some((url, path)),
        });
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let mut slots = 3usize.saturating_sub(
            self.jobs
                .iter()
                .filter(|j| j.queued.is_none() && !j.done.load(Ordering::Relaxed))
                .count(),
        );
        for job in &mut self.jobs {
            if slots == 0 {
                break;
            }
            let Some((url, path)) = job.queued.take() else {
                continue;
            };
            if job.cancel.load(Ordering::Relaxed) {
                *job.status.lock().unwrap() = "Cancelled".into();
                job.done.store(true, Ordering::Relaxed);
                continue;
            }
            slots -= 1;
            let worker = job.clone();
            let scan = self.data["scan"] != false;
            let repaint = ctx.clone();
            *job.status.lock().unwrap() = "Connecting".into();
            std::thread::spawn(move || {
                let result = download(url, path.clone(), &worker);
                let final_status = match result {
                    Ok(()) if scan => {
                        *worker.status.lock().unwrap() = "Scanning".into();
                        super::safety::scan(&path)
                    },
                    Ok(()) => "Saved".into(),
                    Err(e) => e.to_string(),
                };
                *worker.status.lock().unwrap() = final_status;
                worker.done.store(true, Ordering::Relaxed);
                repaint.request_repaint();
            });
        }
    }
}

impl Ferrite {
    pub fn downloads(&mut self) {
        self.open = !(self.open && self.section == 2);
        self.section = 2;
    }
    fn batch(&mut self, p: &mut Profile) -> Result<(), String> {
        let urls = links(&self.source)?;
        if urls
            .iter()
            .any(|url| url.host_str().is_some_and(super::safety::blocked))
        {
            return Err("Batch contains a locally blocked domain.".into());
        }
        let files = urls.iter().filter(|u| u.scheme() != "magnet").count();
        if files == 1 && urls.len() == 1 {
            let url = urls.into_iter().next().unwrap();
            if let Some(path) = rfd::FileDialog::new()
                .set_file_name(filename(&url))
                .save_file()
            {
                p.enqueue(url, path);
                self.message.clear();
                self.source.clear();
            }
            return Ok(());
        }
        let folder = if files > 0 {
            let Some(dir) = rfd::FileDialog::new()
                .set_title("Choose download folder")
                .pick_folder()
            else {
                return Ok(());
            };
            dir
        } else {
            PathBuf::new()
        };
        let mut torrents = 0;
        let mut used = std::collections::HashSet::new();
        for url in urls {
            if url.scheme() == "magnet" {
                torrent(std::ffi::OsStr::new(url.as_str()))
                    .map_err(|e| format!("HyperDownload: {e}"))?;
                torrents += 1;
                continue;
            }
            let name = filename(&url);
            let mut path = folder.join(&name);
            let mut n = 1;
            while path.exists() || !used.insert(path.to_string_lossy().to_lowercase()) {
                path = folder.join(format!("{n}-{name}"));
                n += 1;
            }
            p.enqueue(url, path);
        }
        self.source.clear();
        self.message = format!("{files} files queued · {torrents} magnets passed to HyperDownload");
        Ok(())
    }

    fn downloads_ui(&mut self, ui: &mut egui::Ui, p: &mut Profile, current: &str) {
        ui.add(
            egui::TextEdit::multiline(&mut self.source)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text("Paste HTTP, HTTPS or magnet links, one per line"),
        );
        ui.horizontal_wrapped(|ui| {
            if ui.button("Start downloads").clicked() {
                ui.ctx().request_repaint();
                if let Err(e) = self.batch(p) {
                    self.message = e;
                }
            }
            if ui
                .add_enabled(!current.is_empty(), egui::Button::new("Add current URL"))
                .clicked()
            {
                if !self.source.is_empty() {
                    self.source.push('\n');
                }
                self.source.push_str(current);
            }
            if ui.button("Open .torrent").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("BitTorrent", &["torrent"])
                    .pick_file()
                {
                    self.message = match torrent(path.as_os_str()) {
                        Ok(()) => "Sent to HyperDownload".into(),
                        Err(e) => e.to_string(),
                    };
                }
            }
            if ui.button("Clear finished").clicked() {
                p.jobs.retain(|j| !j.done.load(Ordering::Relaxed));
            }
        });
        ui.small("Three direct transfers at once, without site cookies. Manage torrents and seeding in rustyfiles Status Center.");
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        p.jobs.retain(|job| {
            ui.horizontal(|ui| {
                let done = job.done.load(Ordering::Relaxed);
                if !done {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                }
                if ui
                    .small_button(if done { "Dismiss" } else { "Cancel" })
                    .clicked()
                {
                    if done {
                        return false;
                    }
                    job.cancel.store(true, Ordering::Relaxed);
                }
                ui.strong(job.status.lock().unwrap().as_str());
                ui.add(egui::Label::new(&job.name).truncate())
                    .on_hover_text(&job.name);
                true
            })
            .inner
        });
    }
}

static STRICT: AtomicBool = AtomicBool::new(false);
static LIGHT: AtomicBool = AtomicBool::new(false);
pub fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

fn valid_page(raw: &str) -> Option<Url> {
    Url::parse(raw).ok().filter(|u| {
        matches!(u.scheme(), "https" | "http") && u.username().is_empty() && u.password().is_none()
    })
}
fn snapshot(window: &ServoShellWindow) -> Vec<String> {
    window
        .webviews()
        .into_iter()
        .filter_map(|(_, v)| valid_page(v.url()?.as_str()).map(|u| u.to_string()))
        .collect()
}
fn restore(value: &Value, window: &ServoShellWindow) {
    if let Some(items) = value.as_array() {
        for addr in items
            .iter()
            .take(50)
            .filter_map(|v| valid_page(v.as_str()?))
        {
            window.queue_user_interface_command(UserInterfaceCommand::OpenPage(addr));
        }
    }
}

impl Ferrite {
    pub fn suggestions(
        &self,
        ctx: &mut egui::Ui,
        window: &ServoShellWindow,
        query: &str,
    ) -> Option<String> {
        if query.len() < 2 {
            return None;
        }
        let lower = query.to_lowercase();
        let mut target = None;
        PROFILE.with_borrow(|p| {
            let mut seen = std::collections::HashSet::new();
            let entries: Vec<_> = ["bookmarks", "history"]
                .into_iter()
                .flat_map(|key| p.data[key].as_array().into_iter().flatten())
                .filter_map(|v| {
                    let url = v[0].as_str()?;
                    let title = v[1].as_str()?;
                    if (url.to_lowercase().contains(&lower)
                        || title.to_lowercase().contains(&lower))
                        && seen.insert(url)
                    {
                        Some((url, title))
                    } else {
                        None
                    }
                })
                .take(4)
                .collect();
            if entries.is_empty() {
                return;
            }
            egui::Panel::top("suggestions").show(ctx, |ui| {
                for (url, title) in entries {
                    if ui
                        .add(
                            egui::Button::new(format!("{title}   {url}"))
                                .frame(false)
                                .truncate(),
                        )
                        .clicked()
                    {
                        target = Some(url.to_owned());
                        window
                            .queue_user_interface_command(UserInterfaceCommand::Go(url.to_owned()));
                    }
                }
            });
        });
        target
    }

    fn transfer(&mut self, ui: &mut egui::Ui, p: &mut Profile, window: &ServoShellWindow) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Save session").clicked() {
                p.data["session"] = json!(snapshot(window));
                p.save();
            }
            let count = p.data["session"].as_array().map_or(0, Vec::len);
            if ui
                .add_enabled(
                    count > 0,
                    egui::Button::new(format!("Reopen {} tabs", count.min(50))),
                )
                .clicked()
            {
                restore(&p.data["session"], window);
            }
            if ui.button("Forget session").clicked() {
                p.data["session"] = json!([]);
                p.save();
            }
        });
        ui.collapsing("Transfer between devices",|ui|{
            ui.label("Plain JSON with bookmarks, history and current web addresses. Keep private. Import merges bookmarks and history and replaces the saved session.");
            if ui.button("Export a copy").clicked() && let Some(path)=rfd::FileDialog::new().set_file_name("grove-data.json").save_file(){
                let data=json!({"bookmarks":p.data["bookmarks"],"history":p.data["history"],"session":snapshot(window)});
                self.transfer_status=fs::File::create_new(path).and_then(|mut f|f.write_all(data.to_string().as_bytes())).map(|()|"Exported".to_string()).unwrap_or_else(|e|e.to_string());
            }
            if ui.button("Import JSON").clicked() && let Some(path)=rfd::FileDialog::new().add_filter("Ferrite JSON",&["json"]).pick_file(){
                self.transfer_status=import(p,path).unwrap_or_else(|e|e.to_string());
            }
            ui.label(&self.transfer_status);
        });
    }
}
fn import(p: &mut Profile, path: PathBuf) -> io::Result<String> {
    let file = fs::File::open(path)?;
    let data: Value = serde_json::from_reader(file.take(4_000_000))?;
    if !["history", "bookmarks", "session"]
        .iter()
        .all(|k| data[*k].is_array())
    {
        return Err(io::Error::other("Expected a Ferrite export"));
    }
    for k in ["history", "bookmarks"] {
        let list = p.data[k].as_array_mut().unwrap();
        for item in data[k].as_array().unwrap().iter().take(1500) {
            if let Some(url) = item[0].as_str().and_then(valid_page)
                && let Some(label) = item[1].as_str()
                && !list.iter().any(|v| v[0] == url.as_str())
            {
                list.push(json!([
                    url.as_str(),
                    label.chars().take(256).collect::<String>()
                ]));
            }
        }
        if k == "history" {
            list.truncate(300);
        }
    }
    p.data["session"] = json!(
        data["session"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| valid_page(v.as_str()?))
            .take(50)
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
    );
    p.save();
    Ok("Imported. Use Reopen tabs to load the saved session.".into())
}

impl Ferrite {
    pub fn shortcuts(&mut self, ctx: &egui::Ui) -> bool {
        let mut used = false;
        PROFILE.with_borrow(|p| {
            let options = [egui::Key::R, egui::Key::J, egui::Key::B];
            let key = options[p.data["hotkey"].as_u64().unwrap_or(0).min(2) as usize];
            if ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, key)
            }) {
                self.open = !(self.open && self.section == 4);
                self.section = 4;
                used = true;
            }
        });
        used
    }
    fn park(&mut self, ui: &mut egui::Ui, window: &ServoShellWindow) {
        ui.collapsing("Free memory",|ui|{
            ui.label("Close inactive, unpinned web tabs and keep their addresses in this window. Unsaved edits and playback will be lost.");
            if ui.button("Park inactive tabs").clicked(){
                let active=window.active_webview().map(|v|v.id());
                for (id,v) in window.webviews(){
                    if Some(id)!=active && !self.desk.pinned(id) && let Some(url)=v.url().and_then(|u|valid_page(u.as_str())){
                        self.parked.push(url);
                        window.queue_user_interface_command(UserInterfaceCommand::CloseWebView(id));
                    }
                }
            }
            if !self.parked.is_empty() && ui.button(format!("Restore {} parked tabs",self.parked.len())).clicked(){
                for url in self.parked.drain(..){window.queue_user_interface_command(UserInterfaceCommand::OpenPage(url));}
            }

        });
    }
}

impl Profile {
    fn open_vault(&mut self, ctx: egui::Context) -> io::Result<()> {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let profile = self
            .path
            .as_ref()
            .ok_or_else(|| io::Error::other("No local profile"))?;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv");
        let mut cmd = Command::new(root.join(if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        }));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .args(["-I", "-c", include_str!("vault.py")])
            .arg(profile)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        self.vault = Some(rx);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(data) = serde_json::from_str::<Value>(&line) {
                    if tx.send(data).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            }
            if !child.wait().is_ok_and(|s| s.success()) {
                let _ = tx.send(json!({"failed":true}));
            }
            drop(tx);
            ctx.request_repaint();
        });
        Ok(())
    }
    fn poll_vault(&mut self) {
        use std::sync::mpsc::TryRecvError;
        while let Some(rx) = &self.vault {
            match rx.try_recv() {
                Ok(data) => {
                    if let Some(identity) = data["identity"].as_str() { self.identity = identity.to_owned(); } else if data["failed"] == true {
                        self.error =
                            "Vault failed to start. Check Ferrite's Python environment.".into();
                    } else {
                        let mut changed = false;
                        for key in ["bookmarks", "history"] {
                            if let Some(entries) = data[key].as_array() {
                                let list = self.data[key].as_array_mut().unwrap();
                                for item in entries.iter().take(1500) {
                                    if key == "history" && list.len() >= 300 {
                                        break;
                                    }
                                    if let Some(url) = item[0].as_str().and_then(valid_page)
                                        && let Some(label) = item[1].as_str()
                                        && !list.iter().any(|v| v[0] == url.as_str())
                                    {
                                        list.push(json!([
                                            url.as_str(),
                                            label.chars().take(256).collect::<String>()
                                        ]));
                                        changed = true;
                                    }
                                }
                            }
                        }
                        if let Some(session) = data["session"].as_array() {
                            self.data["session"] = json!(
                                session
                                    .iter()
                                    .filter_map(|v| valid_page(v.as_str()?))
                                    .take(50)
                                    .map(|u| u.to_string())
                                    .collect::<Vec<_>>()
                            );
                            changed = true;
                        }
                        if changed {
                            self.save();
                        }
                    }
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.identity.clear(); self.vault = None;
                    break;
                },
            }
        }
    }
}

// Only accept a permutation of widget IDs, their widths and a palette index.
// Never pass free-form page content or profile data across this boundary.
fn valid_dashboard(code: &str) -> bool {
    if code.len() != 11 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let b = code.as_bytes();
    let mut ids = b[..5].to_vec();
    ids.sort_unstable();
    ids == b"01234" && b[5..].iter().all(|v| *v <= b'2')
}

pub(crate) fn dashboard_changed(view: &servo::WebView) {
    if crate::restricted_session() || !view.url().is_some_and(|url| url.as_str() == "servo:newtab") {
        return;
    }
    view.evaluate_javascript(
        "location.href === 'servo:newtab' && window.takeLayout ? window.takeLayout() : ''".to_owned(),
        |result| {
            if let Ok(servo::JSValue::String(code)) = result {
                if valid_dashboard(&code) {
                    PROFILE.with_borrow_mut(|p| {
                        p.data["dashboard"] = json!(code);
                        p.save();
                    });
                }
            }
        },
    );
}

pub(crate) fn loaded(view: &servo::WebView) {
    if view.url().is_some_and(|url| url.as_str() == "servo:newtab") {
        PROFILE.with_borrow(|p| {
            if let Some(code) = p.data["dashboard"].as_str().filter(|code| valid_dashboard(code)) {
                view.evaluate_javascript(
                    format!("location.href === 'servo:newtab' && window.restoreLayout && restoreLayout('{code}')"),
                    |_| {},
                );
            }
        });
        return;
    }
    PROFILE.with(|cell| {
        if let Ok(p) = cell.try_borrow() {
            super::apps::apply(view, &p.data["styles"]);
        }
    });
}

impl Ferrite {
    fn apps(&mut self, ui: &mut egui::Ui, p: &mut Profile, current: &str) {
        let mut dirty = false;
        let current = super::apps::app_url(current);
        ui.strong("Site apps");
        ui.label("Open a saved HTTPS page in a separate Ferrite window. Query strings and fragments are omitted.");
        if !p.data["apps"].is_array() {
            p.data["apps"] = json!([])
        }
        let apps = p.data["apps"].as_array_mut().unwrap();
        if let Some(url) = current {
            if ui
                .add_enabled(
                    !apps.iter().any(|v| v == url.as_str()),
                    egui::Button::new(format!("Save {}", url.host_str().unwrap_or(""))),
                )
                .clicked()
            {
                apps.push(json!(url.as_str()));
                dirty = true;
            }
        }
        apps.retain(|v| {
            let Some(url) = v.as_str() else { return false };
            ui.horizontal(|ui| {
                if ui.small_button("Open").clicked()
                    && let Err(e) = super::apps::launch(url)
                {
                    self.app_status = e.to_string();
                }
                if ui.small_button("Remove").clicked() {
                    dirty = true;
                    return false;
                }
                ui.add(egui::Label::new(url).truncate());
                true
            })
            .inner
        });
        ui.separator();
        ui.strong("Style extensions");
        ui.label("Import trusted unpacked Manifest V3 CSS extensions only. Styles can change page content and load remote assets. Reload pages after changing styles.");
        if !p.data["styles"].is_array() {
            p.data["styles"] = json!([])
        }
        let styles = p.data["styles"].as_array_mut().unwrap();
        if ui.button("Import extension folder").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            match super::apps::extension(&dir) {
                Ok(item) => {
                    styles.push(item);
                    dirty = true;
                    self.app_status =
                        "Imported disabled. Review the sites below before enabling.".into();
                },
                Err(e) => self.app_status = e.to_string(),
            }
        }
        ui.label(&self.app_status);
        styles.retain_mut(|v| {
            ui.horizontal_wrapped(|ui| {
                let mut on = v["enabled"] == true;
                if ui
                    .checkbox(&mut on, v["name"].as_str().unwrap_or("Style"))
                    .changed()
                {
                    v["enabled"] = json!(on);
                    dirty = true;
                }
                if ui.small_button("Remove").clicked() {
                    dirty = true;
                    return false;
                }
                for r in v["rules"].as_array().into_iter().flatten() {
                    ui.small(r["patterns"].to_string());
                }
                true
            })
            .inner
        });
        if dirty {
            p.save();
        }
    }
}

pub(crate) fn allowed(raw: &str) -> bool {
    matches!(
        raw,
        "servo:newtab" | "about:blank" | "resource:///newtab.css" | "resource:///roadster.png"
    ) || Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
    })
}
