//! System space: what the treemap can't explain (`scan::system::gather`), each with its size, a
//! plain explanation and a command or System Settings path to copy. Read-only, except Docker's
//! prune commands: nothing pre-selected, then an in-app list, then a native prompt, both saying
//! it cannot be undone. That is the app's only permanent delete, and Docker does it.
use crate::app::DiskApp;
use crate::theme::Tokens;
use crate::ui::{self, icon};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::{Disableable as _, IconName};
use scan::human;
use scan::system::{self, Item, ItemKind, Prune, Report, RunError};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

pub enum SystemState {
    Loading,
    Ready(Rc<Report>),
}

pub struct SystemView {
    pub state: SystemState,
    pub selected: BTreeSet<Prune>,
    pub confirm: bool,
    pub running: bool,
    /// Commands of the last cleanup that failed, with why.
    pub result: Option<Vec<(Prune, String)>>,
    generation: u64,
}

/// (title, explanation, where to go in the system's UI)
fn texts(k: ItemKind) -> (String, String, Option<String>) {
    match k {
        ItemKind::TimeMachineSnapshots => (
            i18n::t!("app.system.tm.title"),
            i18n::t!("app.system.tm.why"),
            None,
        ),
        ItemKind::Swap => (
            i18n::t!("app.system.swap.title"),
            i18n::t!("app.system.swap.why"),
            Some(i18n::t!("app.system.swap.fix")),
        ),
        ItemKind::StagedUpdate => (
            i18n::t!("app.system.update.title"),
            i18n::t!("app.system.update.why"),
            Some(i18n::t!("app.system.update.fix")),
        ),
        ItemKind::Purgeable => (
            i18n::t!("app.system.purgeable.title"),
            i18n::t!("app.system.purgeable.why"),
            Some(i18n::t!("app.system.purgeable.fix")),
        ),
        ItemKind::DockerImage => (
            i18n::t!("app.system.docker_image.title"),
            i18n::t!("app.system.docker_image.why"),
            Some(i18n::t!("app.system.docker_image.fix")),
        ),
        ItemKind::OrbStackImage => (
            i18n::t!("app.system.orbstack.title"),
            i18n::t!("app.system.orbstack.why"),
            Some(i18n::t!("app.system.orbstack.fix")),
        ),
        ItemKind::IosBackups => (
            i18n::t!("app.system.ios.title"),
            i18n::t!("app.system.ios.why"),
            Some(i18n::t!("app.system.ios.fix")),
        ),
        ItemKind::SimulatorRuntimes => (
            i18n::t!("app.system.sim.title"),
            i18n::t!("app.system.sim.why"),
            Some(i18n::t!("app.system.sim.fix")),
        ),
        ItemKind::UnifiedLogs => (
            i18n::t!("app.system.logs.title"),
            i18n::t!("app.system.logs.why"),
            None,
        ),
        ItemKind::Journal => (
            i18n::t!("app.system.journal.title"),
            i18n::t!("app.system.journal.why"),
            None,
        ),
    }
}

fn count_text(i: &Item) -> Option<String> {
    let n = i.count;
    if n == 0 {
        return None;
    }
    Some(match i.kind {
        ItemKind::TimeMachineSnapshots => i18n::tn!("app.system.snapshots", n),
        ItemKind::StagedUpdate => i18n::tn!("app.system.update_snapshots", n),
        ItemKind::IosBackups => i18n::tn!("app.system.backups", n),
        ItemKind::SimulatorRuntimes => i18n::tn!("app.system.runtimes", n),
        _ => return None,
    })
}

fn prune_texts(p: Prune) -> (String, String) {
    match p {
        Prune::BuildCache => (
            i18n::t!("app.system.docker.build_cache"),
            i18n::t!("app.system.docker.build_cache_why"),
        ),
        Prune::Containers => (
            i18n::t!("app.system.docker.containers"),
            i18n::t!("app.system.docker.containers_why"),
        ),
        Prune::Images => (
            i18n::t!("app.system.docker.images"),
            i18n::t!("app.system.docker.images_why"),
        ),
        Prune::Volumes => (
            i18n::t!("app.system.docker.volumes"),
            i18n::t!("app.system.docker.volumes_why"),
        ),
    }
}

fn run_error(e: RunError) -> String {
    match e {
        RunError::NotFound => i18n::t!("app.system.err.not_found"),
        RunError::TimedOut => i18n::t!("app.system.err.timed_out"),
        RunError::Failed(s) => s,
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// (available for important usage, available) of the boot volume, as Finder counts them.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 macros check a `cargo-clippy` feature
fn capacity() -> Option<(u64, u64)> {
    use objc::runtime::{NO, Object};
    use objc::{class, msg_send, sel, sel_impl};
    type Id = *mut Object;
    // SAFETY: plain Foundation calls on objects created and released inside this pool.
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let s = |c: &std::ffi::CStr| -> Id {
            msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()]
        };
        let url: Id = msg_send![class!(NSURL), fileURLWithPath: s(c"/")];
        let get = |key: &std::ffi::CStr| -> Option<u64> {
            let mut v: Id = std::ptr::null_mut();
            let ok: objc::runtime::BOOL = msg_send![url, getResourceValue: &mut v forKey: s(key) error: std::ptr::null_mut::<Id>()];
            if ok == NO || v.is_null() {
                return None;
            }
            let n: i64 = msg_send![v, longLongValue];
            u64::try_from(n).ok()
        };
        let r = get(c"NSURLVolumeAvailableCapacityForImportantUsageKey")
            .zip(get(c"NSURLVolumeAvailableCapacityKey"));
        let _: () = msg_send![pool, drain];
        r
    }
}

#[cfg(not(target_os = "macos"))]
fn capacity() -> Option<(u64, u64)> {
    None
}

impl DiskApp {
    pub fn open_system(&mut self, cx: &mut Context<Self>) {
        self.close_dev(cx);
        if self.system.is_none() {
            self.system = Some(SystemView {
                state: SystemState::Loading,
                selected: BTreeSet::new(),
                confirm: false,
                running: false,
                result: None,
                generation: 0,
            });
            self.load_system(cx);
        }
        cx.notify();
    }

    pub fn close_system(&mut self, cx: &mut Context<Self>) {
        self.system = None;
        cx.notify();
    }

    fn load_system(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.system.as_mut() else {
            return;
        };
        s.generation += 1;
        let generation = s.generation;
        s.state = SystemState::Loading;
        let task = cx.background_executor().spawn(async move {
            system::gather(&system::Env::system(home(), capacity()), &system::Commands)
        });
        cx.spawn(async move |this, cx| {
            let report = task.await;
            this.update(cx, |this, cx| {
                let Some(s) = this.system.as_mut().filter(|s| s.generation == generation) else {
                    return;
                };
                if report.docker.is_none() {
                    s.selected.clear();
                }
                s.state = SystemState::Ready(Rc::new(report));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn sys_toggle(&mut self, p: Prune, on: bool, cx: &mut Context<Self>) {
        if let Some(s) = self.system.as_mut() {
            if on {
                s.selected.insert(p);
            } else {
                s.selected.remove(&p);
            }
        }
        cx.notify();
    }

    fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast(i18n::t!("app.system.copied"), cx);
    }

    /// The second confirmation (native), then Docker's prune commands one by one.
    fn sys_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.system.as_mut() else {
            return;
        };
        let SystemState::Ready(report) = &s.state else {
            return;
        };
        let Some(docker) = report.docker.clone() else {
            return;
        };
        let chosen: Vec<Prune> = s.selected.iter().copied().collect();
        if chosen.is_empty() || s.running {
            return;
        }
        let msg = i18n::tn!("app.system.confirm2", chosen.len() as u64);
        let detail = format!(
            "{}\n\n{}",
            chosen
                .iter()
                .map(|p| p.command_line())
                .collect::<Vec<_>>()
                .join("\n"),
            i18n::t!("app.system.confirm2_detail")
        );
        let (ok, cancel) = (i18n::t!("app.system.delete_ok"), i18n::t!("common.cancel"));
        let rx = window.prompt(
            PromptLevel::Critical,
            &msg,
            Some(&detail),
            &[ok.as_str(), cancel.as_str()],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if rx.await != Ok(0) {
                return;
            }
            let go = this.update(cx, |this, cx| {
                if let Some(s) = this.system.as_mut() {
                    s.running = true;
                    s.confirm = false;
                }
                cx.notify();
            });
            if go.is_err() {
                return;
            }
            let failed = cx
                .background_executor()
                .spawn(async move {
                    chosen
                        .into_iter()
                        .filter_map(|p| {
                            system::prune(&docker, p, &system::Commands)
                                .err()
                                .map(|e| (p, run_error(e)))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(s) = this.system.as_mut() {
                    s.running = false;
                    s.selected.clear();
                    s.result = Some(failed);
                }
                this.load_system(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_system(&mut self, t: &Tokens, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.system.as_ref() else {
            return div().into_any_element();
        };
        let header = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .py(px(14.))
            .border_b_1()
            .border_color(t.border)
            .bg(t.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(IconName::Cpu, 18., t.accent))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(i18n::t!("app.system.title")),
                    )
                    .child(
                        ui::outline_button(t, "sys-refresh")
                            .child(icon(IconName::Redo, 14., t.ink))
                            .child(i18n::t!("app.system.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.load_system(cx))),
                    )
                    .child(
                        ui::icon_button(t, "sys-close", IconName::Close, true)
                            .on_click(cx.listener(|this, _, _, cx| this.close_system(cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(t.ink_muted)
                    .child(i18n::t!("app.system.subtitle")),
            );
        let body: AnyElement = match &s.state {
            SystemState::Loading => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(14.))
                .text_color(t.ink_muted)
                .child(i18n::t!("app.system.loading"))
                .into_any_element(),
            SystemState::Ready(r) => self.render_system_list(t, r.clone(), cx),
        };
        let dialog = s.confirm.then(|| self.render_system_confirm(t, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .children(dialog)
            .into_any_element()
    }

    fn render_system_list(&self, t: &Tokens, r: Rc<Report>, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.system.as_ref() else {
            return div().into_any_element();
        };
        let mut list = div()
            .id("sys-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(12.))
            .gap(px(10.));
        if let Some(failed) = &s.result {
            let mut note = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(12.))
                .rounded(px(10.))
                .bg(t.accent_soft)
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(i18n::t!("app.system.done")),
                );
            for (p, why) in failed {
                note = note.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.danger)
                        .child(i18n::t!(
                            "app.system.failed",
                            cmd = p.command_line(),
                            detail = why
                        )),
                );
            }
            list = list.child(note);
        }
        if r.items.is_empty() && r.docker.is_none() {
            list = list.child(
                div()
                    .py(px(30.))
                    .text_center()
                    .text_size(px(13.))
                    .text_color(t.ink_muted)
                    .child(i18n::t!("app.system.none")),
            );
        }
        let mono = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(t.canvas)
                .text_size(px(11.5))
                .font_family("Menlo") // i18n-ok: font
                .child(text)
        };
        for (i, item) in r.items.iter().enumerate() {
            let (title, why, settings) = texts(item.kind);
            let size = match (item.bytes, item.limit) {
                (Some(b), Some(l)) if l > b => {
                    i18n::t!("app.system.limit", size = human(b), limit = human(l))
                }
                (Some(b), _) => human(b),
                (None, _) => i18n::t!("app.system.unknown_size"),
            };
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .rounded(px(10.))
                .border_1()
                .border_color(t.border)
                .bg(t.surface)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .children(count_text(item).map(|c| {
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(t.ink_muted)
                                .child(c)
                        }))
                        .child(div().flex_none().text_size(px(14.)).child(size)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(17.))
                        .text_color(t.ink_muted)
                        .child(why),
                );
            if !item.names.is_empty() {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.ink_muted)
                        .child(item.names.join(" · ")),
                );
            }
            if let Some(p) = &item.path {
                card = card.child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.ink_faint)
                        .truncate()
                        .child(p.display().to_string()),
                );
            }
            if item.unreadable {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.warn)
                        .child(i18n::t!("app.system.unreadable")),
                );
            }
            for (j, text) in item
                .kind
                .command()
                .map(str::to_string)
                .into_iter()
                .chain(settings)
                .enumerate()
            {
                let copy = text.clone();
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(mono(text))
                        .child(
                            ui::outline_button(t, ("sys-copy", i * 4 + j))
                                .child(icon(IconName::Copy, 13., t.ink))
                                .child(i18n::t!("app.system.copy"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.copy_text(copy.clone(), cx)
                                })),
                        ),
                );
            }
            list = list.child(card);
        }
        if let Some(d) = &r.docker {
            list = list.child(
                div()
                    .pt(px(10.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(i18n::t!("app.system.docker.title")),
            );
            list = list.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .text_color(t.ink_muted)
                    .child(i18n::t!("app.system.docker.subtitle")),
            );
            for (i, p) in Prune::ALL.into_iter().enumerate() {
                let (label, why) = prune_texts(p);
                let on = s.selected.contains(&p);
                let row = d.row(p.row());
                let stats = row
                    .map(|r| {
                        i18n::t!(
                            "app.system.docker.row",
                            size = human(r.size),
                            reclaimable = human(r.reclaimable)
                        )
                    })
                    .unwrap_or_default();
                let mut line = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Checkbox::new(("sys-prune", i))
                            .checked(on)
                            .disabled(s.running)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.sys_toggle(p, *on, cx)
                            })),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(13.)).child(label));
                if p.careful() {
                    line = line.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .rounded(px(5.))
                            .bg(t.danger.opacity(0.14))
                            .text_color(t.danger)
                            .text_size(px(10.5))
                            .child(i18n::t!("app.system.docker.careful")),
                    );
                }
                line = line.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(t.ink_muted)
                        .child(stats),
                );
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(line)
                        .child(
                            div()
                                .pl(px(26.))
                                .text_size(px(11.5))
                                .line_height(px(15.))
                                .text_color(if p == Prune::Volumes {
                                    t.danger
                                } else {
                                    t.ink_muted
                                })
                                .child(why),
                        )
                        .child(
                            div()
                                .pl(px(26.))
                                .text_size(px(11.))
                                .text_color(t.ink_faint)
                                .font_family("Menlo") // i18n-ok: font
                                .child(p.command_line()),
                        ),
                );
            }
            let any = !s.selected.is_empty() && !s.running;
            let button = if s.running {
                div()
                    .text_size(px(13.))
                    .text_color(t.ink_muted)
                    .child(i18n::t!("app.system.running"))
                    .into_any_element()
            } else {
                ui::filled_button(t, "sys-clean", t.danger)
                    .child(i18n::t!("app.system.docker.clean"))
                    .when(any, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            if let Some(s) = this.system.as_mut() {
                                s.confirm = true;
                            }
                            cx.notify();
                        }))
                    })
                    .when(!any, |b| b.opacity(0.5))
                    .into_any_element()
            };
            list = list.child(div().flex().justify_end().pt(px(6.)).child(button));
        }
        list.into_any_element()
    }

    /// First confirmation: every command, and that it can't be undone.
    fn render_system_confirm(&self, t: &Tokens, cx: &mut Context<Self>) -> AnyElement {
        let chosen: Vec<Prune> = self
            .system
            .as_ref()
            .map(|s| s.selected.iter().copied().collect())
            .unwrap_or_default();
        let lines = chosen
            .iter()
            .map(|p| p.command_line())
            .collect::<Vec<_>>()
            .join("\n");
        let volumes = chosen.contains(&Prune::Volumes);
        let close = cx.listener(|this, _, _, cx| {
            if let Some(s) = this.system.as_mut() {
                s.confirm = false;
            }
            cx.notify();
        });
        let card = div()
            .id("sys-confirm")
            .flex()
            .flex_col()
            .gap(px(12.))
            .w(px(600.))
            .p(px(22.))
            .rounded(px(16.))
            .border_1()
            .border_color(t.border)
            .bg(t.surface)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(i18n::tn!("app.system.confirm_title", chosen.len() as u64)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(t.danger)
                    .child(i18n::t!("app.system.confirm_how")),
            )
            .when(volumes, |d| {
                d.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.danger)
                        .child(i18n::t!("app.system.docker.volumes_why")),
                )
            })
            .child(
                div()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t.canvas)
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .font_family("Menlo") // i18n-ok: font
                    .child(lines),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        ui::outline_button(t, "sys-confirm-cancel")
                            .child(i18n::t!("common.cancel"))
                            .on_click(close),
                    )
                    .child(
                        ui::filled_button(t, "sys-confirm-ok", t.danger)
                            .child(i18n::t!("app.system.confirm_ok"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.sys_prune(window, cx)),
                            ),
                    ),
            );
        let close_bg = cx.listener(|this, _, _, cx| {
            if let Some(s) = this.system.as_mut() {
                s.confirm = false;
            }
            cx.notify();
        });
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(if t.dark { 0.55 } else { 0.32 }))
            .on_mouse_down(MouseButton::Left, close_bg)
            .child(card)
            .into_any_element()
    }
}
