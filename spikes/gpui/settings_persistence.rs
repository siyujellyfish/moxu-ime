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
    fn call(&self, arguments: &[&str]) -> Result<AppearanceRecord, ()> {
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
        // The trusted helper emits a bounded single line and no descendants.
        let mut output = Vec::new();
        child.stdout.take().ok_or(())?.take(4097).read_to_end(&mut output).map_err(|_| ())?;
        if output.len() > 4096 { return Err(()); }
        AppearanceRecord::parse(std::str::from_utf8(&output).map_err(|_| ())?.trim())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AppearanceRecord {
    ticket: String,
    orientation: String,
    page: u8,
    font: u8,
    theme: String,
    density: String,
    hints: String,
    accent: String,
    mode: String,
    learning: bool,
    translation: bool,
}

impl AppearanceRecord {
    fn parse(line: &str) -> Result<Self, ()> {
        let parts = line.split('|').collect::<Vec<_>>();
        let [ticket, orientation, page, font, theme, density, hints, accent, mode, learning, translation] = parts.as_slice() else {
            return Err(());
        };
        let page = page.parse().map_err(|_| ())?;
        let font = font.parse().map_err(|_| ())?;
        if !(1..=16).contains(&page) || !(12..=36).contains(&font)
            || !matches!(*orientation, "horizontal" | "vertical")
            || !matches!(*theme, "system" | "light" | "dark")
            || !matches!(*density, "standard" | "compact")
            || !matches!(*hints, "off" | "basic" | "full")
            || !matches!(*mode, "auto" | "zhuyin" | "pinyin" | "english")
            || !(*accent == "system" || (accent.starts_with('#') && accent.len() == 7
                && accent.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)))
            || !(*ticket == "-" || (!ticket.is_empty() && ticket.len() <= 2048
                && ticket.len() % 2 == 0 && ticket.bytes().all(|b| b.is_ascii_hexdigit())))
        { return Err(()); }
        Ok(Self {
            ticket: (*ticket).into(), orientation: (*orientation).into(),
            page, font, theme: (*theme).into(), density: (*density).into(),
            hints: (*hints).into(), accent: (*accent).into(),
            mode: (*mode).into(), learning: learning.parse().map_err(|_| ())?,
            translation: translation.parse().map_err(|_| ())?,
        })
    }

    fn same_values(&self, other: &Self) -> bool {
        self.orientation == other.orientation && self.page == other.page
            && self.font == other.font && self.theme == other.theme
            && self.density == other.density && self.hints == other.hints
            && self.accent == other.accent && self.mode == other.mode
            && self.learning == other.learning && self.translation == other.translation
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General, Input, Appearance, Shortcuts, Resources, Learning, Translation, Privacy, About,
}

impl Section {
    const ALL: [(Self, &'static str); 9] = [
        (Self::General, "一般"), (Self::Input, "輸入"), (Self::Appearance, "外觀"),
        (Self::Shortcuts, "快捷鍵"), (Self::Resources, "詞庫"), (Self::Learning, "學習"),
        (Self::Translation, "翻譯"), (Self::Privacy, "隱私"), (Self::About, "關於"),
    ];
}

struct SettingsView {
    backend: Backend,
    saved: AppearanceRecord,
    draft: AppearanceRecord,
    busy: bool,
    section: Section,
    status: &'static str,
}

#[derive(Clone, Copy)]
enum Edit {
    Page(i16),
    Font(i16),
    Orientation,
    Theme,
    Density,
    Hints,
    Accent,
    Mode,
    Learning,
    Translation,
    Reset,
}

fn cycle(value: &mut String, options: &[&str]) {
    let next = options.iter().position(|&x| x == value.as_str())
        .map_or(0, |i| (i + 1) % options.len());
    *value = options[next].into();
}

impl SettingsView {
    fn change(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if self.busy { return; }
        match edit {
            Edit::Page(delta) => self.draft.page = (i16::from(self.draft.page) + delta).clamp(1,16) as u8,
            Edit::Font(delta) => self.draft.font = (i16::from(self.draft.font) + delta).clamp(12,36) as u8,
            Edit::Orientation => cycle(&mut self.draft.orientation, &["horizontal", "vertical"]),
            Edit::Theme => cycle(&mut self.draft.theme, &["system", "light", "dark"]),
            Edit::Density => cycle(&mut self.draft.density, &["standard", "compact"]),
            Edit::Hints => cycle(&mut self.draft.hints, &["off", "basic", "full"]),
            Edit::Accent => cycle(&mut self.draft.accent, &["system", "#4779B8", "#497E65", "#8762AE"]),
            Edit::Mode => cycle(&mut self.draft.mode, &["auto", "zhuyin", "pinyin", "english"]),
            Edit::Learning => self.draft.learning = !self.draft.learning,
            Edit::Translation => self.draft.translation = !self.draft.translation,
            Edit::Reset => self.draft = self.saved.clone(),
        }
        self.status = if self.draft.same_values(&self.saved) { "無變更" } else { "尚未儲存" };
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.saved.same_values(&self.draft) { return; }
        self.busy = true;
        self.status = "儲存中";
        cx.notify();
        let backend = self.backend.clone();
        let expected = self.saved.ticket.clone();
        let next = self.draft.clone();
        let sent = next.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                backend.call(&[
                    "save-full", &expected, &sent.orientation, &sent.page.to_string(),
                    &sent.font.to_string(), &sent.theme, &sent.density, &sent.hints, &sent.accent,
                    &sent.mode, &sent.learning.to_string(), &sent.translation.to_string(),
                ])
            }).await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(value) if value.same_values(&next) => {
                        view.status = "已儲存";
                        println!("GPUI settings save acknowledged: page_size={}", value.page);
                        view.saved = value.clone();
                        view.draft = value;
                    }
                    _ => {
                        view.status = "儲存失敗或版本已變更，請重新開啟視窗";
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
        let orientation = if self.draft.orientation == "horizontal" { "A 橫向" } else { "C 垂直" };
        let theme = match self.draft.theme.as_str() { "light" => "淺色", "dark" => "深色", _ => "系統" };
        let density = if self.draft.density == "compact" { "緊湊" } else { "標準" };
        let hints = match self.draft.hints.as_str() { "off" => "關閉", "full" => "完整", _ => "精簡" };
        let controls = [
            (format!("候選排列：{orientation}"), Edit::Orientation),
            (format!("主題：{theme}"), Edit::Theme),
            (format!("密度：{density}"), Edit::Density),
            (format!("快捷鍵提示：{hints}"), Edit::Hints),
            (format!("強調色：{}", self.draft.accent), Edit::Accent),
        ];
        let mut nav = div().flex().flex_col().gap_2().w(px(120.));
        for (section, label) in Section::ALL {
            let active = section == self.section;
            nav = nav.child(div().p_2().rounded_md()
                .bg(rgb(if active { 0xdce9df } else { 0xf6f5f0 }))
                .child(label)
                .on_mouse_up(MouseButton::Left, cx.listener(move |view, _: &MouseUpEvent, _, cx| {
                    view.section = section;
                    cx.notify();
                })));
        }
        let mut body = div().flex().flex_col().gap_2().flex_1();
        match self.section {
            Section::General => {
                body = body.child(div().text_xl().child("一般"))
                    .child("墨序繁體中文輸入法")
                    .child("設定儲存後才生效；目前為隔離開發環境。")
                    .child(format!("預設模式：{}", self.draft.mode))
                    .child(format!("候選數：{}／頁", self.draft.page));
            }
            Section::Input => {
                let mode = match self.draft.mode.as_str() {
                    "zhuyin" => "注音", "pinyin" => "拼音", "english" => "英文", _ => "自動",
                };
                body = body.child(div().text_xl().child("輸入"))
                    .child(div().p_2().bg(rgb(0xffffff)).rounded_md()
                        .child(format!("預設輸入模式：{mode}"))
                        .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Mode,cx))))
                    .child("目前保存預設模式；正式宿主切換待安全驗收。");
            }
            Section::Appearance => {
                body = body.child(div().text_xl().child("外觀"));
                for (label, edit) in controls {
                    body = body.child(div().p_2().bg(rgb(0xffffff)).rounded_md().child(label)
                        .on_mouse_up(MouseButton::Left, cx.listener(move |view, _: &MouseUpEvent, _, cx| view.change(edit,cx))));
                }
                body = body
                    .child(div().flex().gap_3()
                        .child(div().p_2().bg(rgb(0xffffff)).rounded_md().child("−")
                            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Page(-1),cx))))
                        .child(div().p_2().child(format!("{} 字／頁（數字鍵最多 9）", self.draft.page)))
                        .child(div().p_2().bg(rgb(0xffffff)).rounded_md().child("+")
                            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Page(1),cx)))))
                    .child(div().flex().gap_3()
                        .child(div().p_2().bg(rgb(0xffffff)).rounded_md().child("−")
                            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Font(-1),cx))))
                        .child(div().p_2().child(format!("候選字級：{} DIP", self.draft.font)))
                        .child(div().p_2().bg(rgb(0xffffff)).rounded_md().child("+")
                            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Font(1),cx)))));
            }
            Section::Shortcuts => {
                let navigation = if self.draft.orientation == "horizontal" {
                    "← → 移動；↓ 展開"
                } else { "↑ ↓ 移動；→ 展開" };
                body = body.child(div().text_xl().child("快捷鍵"))
                    .child(navigation)
                    .child("展開：四向移動；數字鍵選目前欄")
                    .child("有效選字狀態：Space / Enter 確認")
                    .child("Esc 收合或取消；自訂鍵位尚未開放。");
            }
            Section::Resources => {
                body = body.child(div().text_xl().child("詞庫"))
                    .child("字音、詞彙、Emoji／Unicode、語境資源")
                    .child("目前僅驗證開發資源；正式管理與更新尚未開放。");
            }
            Section::Learning => {
                let value = if self.draft.learning { "開啟" } else { "關閉" };
                body = body.child(div().text_xl().child("個人化學習"))
                    .child(div().p_2().bg(rgb(0xffffff)).rounded_md()
                        .child(format!("本機學習偏好：{value}"))
                        .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Learning,cx))))
                    .child("預設關閉。僅在有效資格及成功提交後允許學習。")
                    .child("保存偏好不會開啟資料庫或授予宿主權限。");
            }
            Section::Translation => {
                let value = if self.draft.translation { "開啟" } else { "關閉" };
                body = body.child(div().text_xl().child("翻譯"))
                    .child(div().p_2().bg(rgb(0xffffff)).rounded_md()
                        .child(format!("本機翻譯偏好：{value}"))
                        .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Translation,cx))))
                    .child("僅保存偏好。模型與服務尚未在 P3.3 驗收，不會啟動。");
            }
            Section::Privacy => {
                body = body.child(div().text_xl().child("隱私"))
                    .child("離線設計；無輸入內容日誌、無遙測設定。")
                    .child("敏感、未知或失效的輸入資格禁止學習。")
                    .child("正式宿主隱私驗收尚未完成。");
            }
            Section::About => {
                body = body.child(div().text_xl().child("關於"))
                    .child("墨序 MoXu IME · Phase 3 開發版")
                    .child("Windows 11 x64 目標；目前並非正式發布版。");
            }
        }
        body = body.child(div().flex().gap_3()
            .child(div().p_2().bg(rgb(0xdce9df)).rounded_md().child("儲存設定")
                .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.save(cx))))
            .child(div().p_2().bg(rgb(0xffffff)).rounded_md().child("還原已儲存設定")
                .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, cx| view.change(Edit::Reset,cx)))))
            .child(self.status);
        div().flex().flex_col().gap_3().p_4().size_full()
            .bg(rgb(0xf6f5f0)).text_color(rgb(0x1d2525))
            .child(div().text_xl().child("墨序 MoXu IME"))
            .child(div().flex().gap_3().flex_1().child(nav).child(body))
            .child("僅指定開發資料目錄；尚未連接正式輸入法。")
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let helper = PathBuf::from(args.next().expect("explicit helper path")).canonicalize().expect("helper");
    let root = PathBuf::from(args.next().expect("explicit test data root")).canonicalize().expect("root");
    let smoke = args.next().is_some_and(|x| x == "--smoke");
    let backend = Backend { helper, root };
    let saved = backend.call(&["read-full"]).expect("valid settings");
    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(780.), px(640.)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| cx.new(|_| SettingsView {
                backend, draft:saved.clone(), saved, busy:false, section:Section::Appearance, status:"已載入",
            }),
        );
        cx.spawn(async move |cx| {
            let window = opening.await?;
            cx.update(|cx| {
                cx.activate(true);
                if smoke {
                    // Invoke the same handlers as the UI, not a synthetic mouse click.
                    window.update(cx, |view, _, cx| {
                        view.change(Edit::Page(-2),cx);
                        view.change(Edit::Font(2),cx);
                        view.change(Edit::Orientation,cx);
                        view.change(Edit::Theme,cx);
                        view.change(Edit::Density,cx);
                        view.change(Edit::Hints,cx);
                        view.change(Edit::Accent,cx);
                        view.section = Section::Input;
                        view.change(Edit::Mode,cx);
                        view.section = Section::Learning;
                        view.change(Edit::Learning,cx);
                        view.section = Section::Translation;
                        view.change(Edit::Translation,cx);
                        view.section = Section::Appearance;
                        view.save(cx);
                    })?;
                }
                anyhow::Ok(())
            })
        }).detach_and_log_err(cx);
    });
}
