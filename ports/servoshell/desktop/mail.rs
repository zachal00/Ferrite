// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub(super) fn provider_link(ui: &mut egui::Ui, label: &str, url: &'static str) {
    if ui.link(label).on_hover_text(url).clicked() {
        let program = if cfg!(windows) {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if Command::new(program).arg(url).spawn().is_err() {
            ui.ctx().copy_text(url.to_string());
        }
    }
}
const PROVIDERS: [&str; 4] = ["Gmail", "Microsoft", "Yahoo", "iCloud"];

pub(super) fn transport(request: Value) -> Option<Value> {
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
        .args(["-I", "-S", "-c", include_str!("mail.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child
        .stdin
        .take()?
        .write_all(request.to_string().as_bytes())
        .ok()?;
    let out = child.wait_with_output().ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

#[derive(Default)]
pub(super) struct Mail {
    pub open: bool,
    provider: usize,
    user: String,
    secret: String,
    code: String,
    poll: Option<Instant>,
    oauth: bool,
    connected: bool,
    pending: Option<Receiver<Value>>,
    status: String,
    items: Vec<Value>,
    message: Value,
    compose: bool,
    to: String,
    subject: String,
    body: String,
}

impl Mail {
    fn start(&mut self, ui: &egui::Ui, op: &str, id: &str) {
        if self.pending.is_some() {
            return;
        }
        let req = json!({"provider":PROVIDERS[self.provider],"op":op,"user":self.user.trim(),
            "oauth":self.oauth,"secret":self.secret,"id":id,"to":self.to.trim(),"subject":self.subject,"body":self.body});
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.status = "Connecting...".into();
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let result = transport(req).unwrap_or_else(
                || json!({"error":"Mail helper unavailable. Check the Ferrite Python environment."}),
            );
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn tick(&mut self, ui: &egui::Ui) {
        if let Some(v) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.pending = None;
            self.status.clear();
            if let Some(error) = v["error"].as_str() {
                self.status = error.into();
                if !self.connected {
                    self.code.clear();
                    self.secret.clear();
                    self.poll = None;
                }
            } else if let Some(code) = v["code"].as_str() {
                self.code = code.into();
                self.secret = v["device"].as_str().unwrap_or_default().into();
                self.poll = Some(
                    Instant::now()
                        + Duration::from_secs(v["interval"].as_u64().unwrap_or(5).max(5)),
                );
            } else if v["pending"] == true {
                self.poll = Some(Instant::now() + Duration::from_secs(10));
            } else if let Some(token) = v["token"].as_str() {
                self.code.clear();
                self.user = v["user"].as_str().unwrap_or_default().into();
                self.oauth = true;
                self.secret = token.into();
                self.connected = true;
                self.start(ui, "list", "");
            } else if let Some(items) = v["items"].as_array() {
                self.items = items.clone();
                self.connected = true;
                self.message = Value::Null;
            } else if v["sent"] == true {
                self.compose = false;
                self.to.clear();
                self.subject.clear();
                self.body.clear();
                self.status = "Message accepted for delivery.".into();
            } else {
                self.message = v["message"].clone();
            }
        }
        if let Some(at) = self.poll {
            if Instant::now() >= at {
                self.poll = None;
                self.start(ui, "poll", "");
            } else {
                ui.ctx()
                    .request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    pub fn update(&mut self, ctx: &mut egui::Ui) {
        if !self.open {
            return;
        }
        self.tick(ctx);
        let height = (ctx.available_height() * 0.62).max(110.);
        egui::Panel::top("grove_mail")
            .exact_size(height)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.heading("Ferrite Mail");
                    if self.connected {
                        ui.label(&self.user);
                    }
                    if (self.connected || self.pending.is_some() || !self.code.is_empty())
                        && ui
                            .button(if self.connected { "Sign out" } else { "Cancel" })
                            .clicked()
                    {
                        *self = Self {
                            open: true,
                            ..Default::default()
                        };
                    }
                    if ui.button("Hide").clicked() {
                        self.open = false;
                    }
                    ui.label(&self.status);
                });
                ui.separator();
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("mail_scroll")
                        .show(ui, |ui| {
                            if !self.connected {
                                self.login(ui);
                            } else if self.compose {
                                self.editor(ui);
                            } else {
                                self.inbox(ui);
                            }
                        });
                });
            });
    }

    fn login(&mut self, ui: &mut egui::Ui) {
        if !self.code.is_empty() {
            ui.label("Sign in at microsoft.com/devicelogin using this code. Never share it.");
            ui.heading(&self.code);
            provider_link(
                ui,
                "Open Microsoft sign-in",
                "https://microsoft.com/devicelogin",
            );
            return;
        }
        ui.label("Choose a provider");
        ui.horizontal_wrapped(|ui| {
            for (i, name) in PROVIDERS.iter().enumerate() {
                if ui.selectable_value(&mut self.provider, i, *name).changed() {
                    self.secret.clear();
                    self.user.clear();
                    self.status.clear();
                }
            }
        });
        ui.add_space(10.);
        let (company, web, url) = [
            ("Google", "Gmail", "https://mail.google.com/"),
            (
                "Microsoft",
                "Outlook / Hotmail",
                "https://outlook.live.com/mail/",
            ),
            ("Yahoo", "Yahoo Mail", "https://mail.yahoo.com/"),
            ("Apple", "iCloud Mail", "https://www.icloud.com/mail/"),
        ][self.provider];
        let configured = match self.provider {
            0 => std::env::var_os("GROVE_GOOGLE_CLIENT_ID").is_some(),
            1 => std::env::var_os("GROVE_MICROSOFT_CLIENT_ID").is_some(),
            _ => false,
        };
        ui.heading(format!("Sign in with {company}"));
        ui.label("Enter your password only on the provider's website in your default browser.");
        if configured {
            if ui
                .button(format!("Connect to Ferrite with {company}"))
                .clicked()
            {
                self.secret.clear();
                self.start(ui, "login", "");
                self.status = "Complete sign-in in your browser.".into();
            }
        } else {
            ui.label("Provider sign-in opens webmail. Ferrite is not registered for direct inbox access with this provider.");
        }
        provider_link(ui, &format!("Open {web} in your browser"), url);
        if self.provider == 1 {
            provider_link(
                ui,
                "Open Microsoft 365 mail",
                "https://outlook.office.com/mail/",
            );
            return;
        }
        ui.separator();
        ui.collapsing(
            "Alternative: connect the built-in inbox with an app password",
            |ui| {
                ui.label(
                    "Use a provider-issued app password. Never enter your normal account password.",
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.user)
                        .hint_text("Email address")
                        .desired_width(340.),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.secret)
                        .password(true)
                        .hint_text("App password")
                        .desired_width(340.),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !self.user.trim().is_empty() && !self.secret.is_empty(),
                            egui::Button::new("Connect inbox"),
                        )
                        .clicked()
                    {
                        self.start(ui, "list", "");
                    }
                    provider_link(
                        ui,
                        "Manage app passwords",
                        [
                            "https://myaccount.google.com/apppasswords",
                            "",
                            "https://login.yahoo.com/account/security",
                            "https://account.apple.com/",
                        ][self.provider],
                    );
                });
                ui.label("One account per window. Sign out to clear the session and unsent draft.");
            },
        );
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Discard").clicked() {
                self.compose = false;
                self.to.clear();
                self.subject.clear();
                self.body.clear();
            }
            if ui
                .add_enabled(
                    !self.to.trim().is_empty() && !self.body.trim().is_empty(),
                    egui::Button::new("Send"),
                )
                .clicked()
            {
                self.start(ui, "send", "");
            }
        });
        ui.add(
            egui::TextEdit::singleline(&mut self.to)
                .hint_text("To (one email address)")
                .desired_width(f32::INFINITY),
        );
        ui.add(
            egui::TextEdit::singleline(&mut self.subject)
                .hint_text("Subject")
                .desired_width(f32::INFINITY),
        );
        ui.add(
            egui::TextEdit::multiline(&mut self.body)
                .hint_text("Write a message")
                .desired_rows(8)
                .desired_width(f32::INFINITY),
        );
    }

    fn inbox(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Compose").clicked() {
                self.compose = true;
                self.status.clear();
            }
            if ui.button("Refresh").clicked() {
                self.start(ui, "list", "");
            }
            ui.label("Inbox  /  Latest 30");
        });
        ui.columns(2, |cols| {
            let mut selected = None;
            if self.items.is_empty() {
                cols[0].label("No messages.");
            }
            for item in &self.items {
                let label = format!(
                    "{}\n{}",
                    item["sender"].as_str().unwrap_or_default(),
                    item["subject"].as_str().unwrap_or_default()
                );
                if cols[0]
                    .selectable_label(item["id"] == self.message["id"], label)
                    .clicked()
                {
                    selected = item["id"].as_str();
                }
            }
            let id = selected.map(str::to_owned);
            if let Some(id) = id {
                self.start(&cols[0], "read", &id);
            }
            let reader = &mut cols[1];
            if self.message.is_null() {
                reader.label("Select a message to read.");
                return;
            }
            let field = |key: &str| self.message[key].as_str().unwrap_or_default();
            reader.heading(field("subject"));
            reader.label(field("sender"));
            reader.label(field("date"));
            if reader.button("Reply").clicked() {
                self.to = field("reply").into();
                self.subject = format!("Re: {}", field("subject"));
                self.compose = true;
            }
            reader.separator();
            reader.label(field("body"));
        });
    }
}
