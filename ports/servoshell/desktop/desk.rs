// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::running_app_state::{RunningAppState, UserInterfaceCommand};
use crate::window::{ServoShellWindow, TopLevelWebViewCreationRequest};
use servo::{JSValue, WebView, WebViewId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

thread_local! {
    static LOG:RefCell<Option<(WebViewId,VecDeque<String>)>>=const{RefCell::new(None)};
}
pub(crate) fn record(id: WebViewId, text: impl FnOnce() -> String) {
    LOG.with_borrow_mut(|log| {
        if let Some((target, rows)) = log
            && *target == id
        {
            if rows.len() >= 150 {
                rows.pop_back();
            }
            rows.push_front(text().chars().take(500).collect());
        }
    });
}
pub(crate) fn work() -> bool {
    std::env::var_os("GROVE_WORK").is_some()
}

#[derive(Default)]
pub(super) struct Desk {
    pinned: HashSet<WebViewId>,
    groups: HashMap<WebViewId, String>,
    group: String,
    filter: String,
    floating: bool,
    video: Option<(WebViewId, dpi::PhysicalSize<u32>, bool)>,
    result: Arc<Mutex<String>>,
    voice: Option<Child>,
    page: Option<(WebViewId, String, bool)>,
    summary: bool,
    large: bool,
    selector: String,
    notice: String,
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Desk {
    pub fn tabs(&mut self, window: &ServoShellWindow) -> Vec<(WebViewId, WebView)> {
        let mut views = window.webviews();
        if self.groups.is_empty() && self.pinned.is_empty() {
            self.filter.clear();
            return views;
        }
        self.groups
            .retain(|id, _| window.webview_by_id(*id).is_some());
        self.pinned.retain(|id| window.webview_by_id(*id).is_some());
        let active = window.active_webview().map(|v| v.id());
        views.retain(|(id, _)| {
            self.filter.is_empty()
                || self.pinned.contains(id)
                || Some(*id) == active
                || self.groups.get(id) == Some(&self.filter)
        });
        views.sort_by(|(a, _), (b, _)| {
            self.pinned
                .contains(b)
                .cmp(&self.pinned.contains(a))
                .then_with(|| self.groups.get(a).cmp(&self.groups.get(b)))
        });
        views
    }

    pub fn prefix(&self, id: WebViewId) -> String {
        let pin = if self.pinned.contains(&id) {
            "\u{2605} "
        } else {
            ""
        };
        match self.groups.get(&id) {
            Some(g) => format!("{pin}{g} / "),
            None => pin.into(),
        }
    }
    pub fn workspace(
        &mut self,
        ui: &mut egui::Ui,
        window: &ServoShellWindow,
        state: &RunningAppState,
    ) {
        let Some(view) = window.active_webview() else {
            return;
        };
        let id = view.id();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if self.pinned.contains(&id) {
                    "Unpin tab"
                } else {
                    "Pin tab"
                })
                .clicked()
                && !self.pinned.remove(&id)
            {
                self.pinned.insert(id);
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.group)
                    .hint_text("Group name")
                    .char_limit(24)
                    .desired_width(140.),
            );
            if ui.button("Group active tab").clicked() && !self.group.trim().is_empty() {
                self.groups.insert(id, self.group.trim().into());
                self.group.clear();
            }
            if ui.button("Ungroup").clicked() {
                self.groups.remove(&id);
                self.filter.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.filter, String::new(), "All tabs");
            let mut names = self.groups.values().cloned().collect::<Vec<_>>();
            names.sort();
            names.dedup();
            for name in names {
                if ui
                    .selectable_value(&mut self.filter, name.clone(), &name)
                    .clicked()
                    && let Some((target, _)) = window
                        .webviews()
                        .into_iter()
                        .find(|(i, _)| self.groups.get(i) == Some(&name))
                {
                    window.activate_webview(target);
                }
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(if work() {
                "Work profile"
            } else {
                "Personal profile"
            });
            if ui
                .button(if work() { "Open Personal" } else { "Open Work" })
                .clicked()
            {
                let result = std::env::current_exe().and_then(|exe| {
                    let mut cmd = Command::new(exe);
                    if work() {
                        cmd.env_remove("GROVE_WORK");
                    } else {
                        cmd.env("GROVE_WORK", "1");
                    }
                    cmd.arg("servo:newtab").spawn()
                });
                if let Err(e) = result {
                    self.notice = e.to_string();
                }
            }
            if ui.button("New window").clicked() {
                window.queue_user_interface_command(UserInterfaceCommand::NewWindow(
                    TopLevelWebViewCreationRequest::WithUrl(
                        url::Url::parse("servo:newtab").unwrap(),
                    ),
                ));
            }
            let platform = window.platform_window();
            if let Some(head) = platform.as_headed_window() {
                let win = head.winit_window();
                if ui.button("Tile two windows").clicked() {
                    let other = state
                        .windows()
                        .iter()
                        .map(|w| w.platform_window())
                        .find(|w| {
                            w.as_headed_window()
                                .is_some_and(|h| h.winit_window().id() != win.id())
                        });
                    if let Some(other) = other
                        && let Some(second) = other.as_headed_window()
                        && let Some(screen) = win.current_monitor()
                    {
                        let size = screen.size();
                        let pos = screen.position();
                        for (i, w) in [win, second.winit_window()].iter().enumerate() {
                            w.set_maximized(false);
                            w.set_outer_position(dpi::PhysicalPosition::new(
                                pos.x + i as i32 * (size.width / 2) as i32,
                                pos.y,
                            ));
                            let _ = w.request_inner_size(dpi::PhysicalSize::new(
                                (size.width / 2).saturating_sub(16),
                                size.height.saturating_sub(96),
                            ));
                        }
                        self.notice.clear();
                    } else {
                        self.notice = "Open a second Ferrite window in this profile first.".into();
                    }
                }
                if ui.checkbox(&mut self.floating, "Always on top").changed() {
                    win.set_window_level(if self.floating {
                        winit::window::WindowLevel::AlwaysOnTop
                    } else {
                        winit::window::WindowLevel::Normal
                    });
                }
            }
        });
        ui.label(&self.notice);
    }
    fn stop(&mut self) {
        if let Some(mut child) = self.voice.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    fn read(&mut self, text: &str) {
        self.stop();
        use std::process::Command;
        let mut cmd = Command::new("powershell.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        match cmd.args(["-NoProfile","-NonInteractive","-Command","[Console]::InputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Speech; $v=New-Object System.Speech.Synthesis.SpeechSynthesizer; $v.Speak([Console]::In.ReadToEnd())"])
            .stdin(Stdio::piped()).spawn(){
            Ok(mut child)=>{
                let data=text.to_owned();
                if let Some(mut input)=child.stdin.take(){std::thread::spawn(move||{let _=input.write_all(data.as_bytes());});}
                self.voice=Some(child);
            }
            Err(e)=>self.notice=e.to_string(),
        }
    }
    fn evaluate(&mut self, ui: &egui::Ui, v: &WebView, script: String) {
        self.stop();
        self.result = Arc::new(Mutex::new("Loading...".into()));
        let result = self.result.clone();
        let ctx = ui.ctx().clone();
        v.evaluate_javascript(script, move |value| {
            *result.lock().unwrap() = match value {
                Ok(JSValue::String(s)) => s,
                _ => "No readable content available.".into(),
            };
            ctx.request_repaint();
        });
    }
    pub fn tools(&mut self, ui: &mut egui::Ui, window: &ServoShellWindow, dev: bool) {
        let Some(v) = window.active_webview() else {
            return;
        };
        let page = (
            v.id(),
            v.url().map(|u| u.to_string()).unwrap_or_default(),
            dev,
        );
        if self.page.as_ref() != Some(&page) {
            self.stop();
            self.result = Default::default();
            self.page = Some(page);
        }
        if dev {
            ui.horizontal_wrapped(|ui|{
                ui.add(egui::TextEdit::singleline(&mut self.selector).hint_text("CSS selector, e.g. main").desired_width(170.));
                if ui.button("Inspect").clicked(){
                    let selector=if self.selector.is_empty(){"body"}else{self.selector.as_str()};
                    self.evaluate(ui,&v,format!("(document.querySelector({})?.outerHTML || 'No match').slice(0,16000)",serde_json::json!(selector)));
                }
                if ui.button("Page metrics").clicked(){
                    self.evaluate(ui,&v,"JSON.stringify({elements:document.querySelectorAll('*').length, images:document.images.length, resources:performance.getEntriesByType('resource').length, navigation:performance.getEntriesByType('navigation')},null,2)".into());
                }
                LOG.with_borrow_mut(|log|{
                    if log.as_ref().is_some_and(|(id,_)|*id==v.id()){
                        if ui.button("Stop and clear").clicked(){*log=None;}
                    }else if ui.button("Record network and console").clicked(){*log=Some((v.id(),VecDeque::new()));}
                });
            });
            ui.small(
                "Recording covers one tab. Reload to capture requests. Query strings are omitted.",
            );
            LOG.with_borrow(|log| {
                if let Some((id, lines)) = log
                    && *id == v.id()
                {
                    for line in lines {
                        ui.monospace(line);
                    }
                }
            });
        } else {
            ui.horizontal_wrapped(|ui|{
                if ui.button("Read page").clicked(){
                    self.evaluate(ui,&v,"(document.querySelector('article,main,[role=main]')||document.body).innerText.slice(0,120000)".into());
                }
                ui.checkbox(&mut self.summary,"Key sentences");
                ui.checkbox(&mut self.large,"Large text");
                if ui.button("Highlight selection").clicked(){
                    v.evaluate_javascript("(()=>{const s=getSelection();if(s.rangeCount&&!s.isCollapsed){const r=s.getRangeAt(0);r.surroundContents(document.createElement('mark'));s.removeAllRanges()}})()",|_|{});
                }
            });
        }
        let result = self.result.clone();
        let text = result.lock().unwrap();
        if dev {
            ui.monospace(text.as_str());
            return;
        }
        let display = if self.summary {
            summary(&text)
        } else {
            text.clone()
        };
        #[cfg(windows)]
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!display.is_empty(), egui::Button::new("Read aloud"))
                .clicked()
            {
                self.read(&display);
            }
            if ui.button("Stop voice").clicked() {
                self.stop();
            }
        });
        ui.label(egui::RichText::new(display).size(if self.large { 22. } else { 16. }));
    }
}

fn summary(text: &str) -> String {
    let sentences: Vec<_> = text
        .split_inclusive(['.', '!', '?', '\n'])
        .map(str::trim)
        .filter(|s| s.len() > 45)
        .collect();
    if sentences.is_empty() {
        return text.chars().take(600).collect();
    }
    let mut counts = HashMap::new();
    for word in text.split_whitespace().filter(|w| w.len() > 5) {
        *counts.entry(word.to_lowercase()).or_insert(0usize) += 1;
    }
    let mut scores: Vec<_> = sentences
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let score: usize = s
                .split_whitespace()
                .take(40)
                .map(|w| counts.get(&w.to_lowercase()).copied().unwrap_or(0))
                .sum();
            (std::cmp::Reverse(score), i)
        })
        .collect();
    scores.sort();
    scores.truncate(4);
    scores.sort_by_key(|v| v.1);
    scores
        .iter()
        .map(|v| sentences[v.1])
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl Desk {
    pub fn pinned(&self, id: WebViewId) -> bool {
        self.pinned.contains(&id)
    }
    pub fn mini(&mut self, window: &ServoShellWindow) -> bool {
        let Some(view) = window.active_webview() else {
            return false;
        };
        let platform = window.platform_window();
        let Some(head) = platform.as_headed_window() else {
            return false;
        };
        let win = head.winit_window();
        if let Some((saved, size, max)) = self.video.take() {
            if let Some(original) = window.webview_by_id(saved) {
                original.evaluate_javascript(
                    "document.getElementById('grove-mini-style')?.remove()",
                    |_| {},
                );
            }
            let _ = win.request_inner_size(size);
            win.set_maximized(max);
            win.set_window_level(if self.floating {
                winit::window::WindowLevel::AlwaysOnTop
            } else {
                winit::window::WindowLevel::Normal
            });
            return false;
        }
        self.video = Some((view.id(), win.inner_size(), win.is_maximized()));
        win.set_maximized(false);
        win.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
        let _ = win.request_inner_size(dpi::LogicalSize::new(540., 392.));
        view.evaluate_javascript(r#"(()=>{
            const v=Array.from(document.querySelectorAll('video')).sort((a,b)=>b.clientWidth-a.clientWidth)[0];
            if(!v || document.getElementById('grove-mini-style'))return;
            const style=document.createElement('style');style.id='grove-mini-style';
            v.classList.add('grove-mini-video');
            style.textContent='video.grove-mini-video{position:fixed!important;inset:0!important;width:100vw!important;height:100vh!important;object-fit:contain!important;background:black!important;z-index:2147483647!important}';
            document.head.appendChild(style);
        })()"#,|_|{});
        true
    }
    pub fn in_mini(&self) -> bool {
        self.video.is_some()
    }
}
