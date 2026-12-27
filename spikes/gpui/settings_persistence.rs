//! Independent GPUI settings view backed by the validated Rust persistence helper.
use gpui::{
    App, Bounds, Context, IntoElement, MouseButton, MouseUpEvent, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use std::{
    io::Read, path::PathBuf, process::{Command, Stdio}, thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Clone)]
struct Backend {
    helper: PathBuf,
    root: PathBuf,
}

impl Backend {
    fn call(&self, arguments: &[&str]) -> Result<u8, ()> {
        let mut command = Command::new(&self.helper);
        command.arg(&self.root).args(arguments)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(|_| ())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(());
                }
            }
        };
        if !status.success() { return Err(()); }
        // Trusted helper emits a single bounded line, and spawns no descendants.
        let mut output = Vec::new();
        child.stdout.take().ok_or(())?.take(33).read_to_end(&mut output).map_err(|_| ())?;
        if output.len() > 32 { return Err(()); }
        let page: u8 = std::str::from_utf8(&output).map_err(|_| ())?
            .trim().parse().map_err(|_| ())?;
        if !(1..=16).contains(&page) { return Err(()); }
        Ok(page)
    }
}

struct SettingsView {
    backend: Backend,
    saved: u8,
    draft: u8,
    busy: bool,
    status: &'static str,
}

impl SettingsView {
    fn change(&mut self, delta: i16, cx: &mut Context<Self>) {
        if !self.busy {
            self.draft = (i16::from(self.draft) + delta).clamp(1,16) as u8;
            self.status = "尚未儲存";
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.saved == self.draft { return; }
        self.busy = true;
        self.status = "儲存中";
        cx.notify();
        let backend = self.backend.clone();
        let expected = self.saved;
        let next = self.draft;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                backend.call(&["save-page", &expected.to_string(), &next.to_string()])
            }).await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(value) if value == next => {
                        view.saved = value;
                        view.status = "已儲存";
                        println!("GPUI settings save acknowledged: page_size={value}");
                    }
                    _ => {
                        view.status = "儲存失敗，請重新開啟視窗";
                        println!("GPUI settings save refused");
                    }
                }
                cx.notify();
            });
        }).detach();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex().flex_col().gap_3().p_6().size_full()
            .bg(rgb(0xf6f5f0)).text_color(rgb(0x1d2525))
            .child(div().text_xl().child("墨序 MoXu IME"))
            .child("設定原型 · 每頁候選數量")
            .child(div().flex().gap_3()
                .child(div().p_3().bg(rgb(0xffffff)).rounded_md().child("−")
                    .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(-1,cx))))
                .child(div().p_3().child(format!("{} 字／頁", self.draft)))
                .child(div().p_3().bg(rgb(0xffffff)).rounded_md().child("+")
                    .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(1,cx)))))
            .child(div().p_3().bg(rgb(0xdce9df)).rounded_md().child("儲存設定")
                .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.save(cx))))
            .child(format!("已儲存：{} 字／頁 · {}", self.saved, self.status))
            .child("僅測試指定資料目錄，尚未連接正式輸入法。")
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let helper = PathBuf::from(args.next().expect("explicit helper path")).canonicalize().expect("helper");
    let root = PathBuf::from(args.next().expect("explicit test data root")).canonicalize().expect("root");
    let smoke = args.next().is_some_and(|x| x == "--smoke");
    let backend = Backend { helper, root };
    let page = backend.call(&["read"]).expect("valid settings");
    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(600.), px(400.)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| cx.new(|_| SettingsView {
                backend, saved:page, draft:page, busy:false, status:"已載入",
            }),
        );
        cx.spawn(async move |cx| {
            let window = opening.await?;
            cx.update(|cx| {
                cx.activate(true);
                if smoke {
                    // Invoke the same handlers as the UI, not a synthetic mouse click.
                    window.update(cx, |view, _, cx| {
                        view.change(-2,cx);
                        view.save(cx);
                    })?;
                }
                anyhow::Ok(())
            })
        }).detach_and_log_err(cx);
    });
}
