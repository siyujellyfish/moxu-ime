//! MoXu standalone settings view prototype. No TSF, IPC, network or user data.
use gpui::{App, Bounds, Context, IntoElement, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
use gpui_platform::application;

struct SettingsView;

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex().flex_col().gap_3().p_6().size_full()
            .bg(rgb(0xf6f5f0)).text_color(rgb(0x1d2525))
            .child(div().text_xl().child("墨序 MoXu IME"))
            .child("設定原型 · Windows / GPUI")
            .child(div().p_3().bg(rgb(0xffffff)).rounded_md().child("輸入方式：大千注音、漢語拼音、英文"))
            .child(div().p_3().bg(rgb(0xffffff)).rounded_md().child("候選視窗：獨立 Win32"))
            .child(div().p_3().bg(rgb(0xffffff)).rounded_md().child("翻譯：離線獨立程序"))
            .child("本視窗不會修改輸入法設定。")
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(600.), px(400.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| SettingsView),
        ).expect("open MoXu GPUI settings window");
        cx.activate(true);
        println!("MoXu GPUI window created");
    });
}
