//! Disposable settings helper. No raw input text or production path discovery.
use moxu_settings_spike::{persistence, worker::ReloadWorker, Settings, Store};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

enum Watch {
    Page { expected: u8, next: u8 },
    Full(Vec<String>),
}

fn watch(root: PathBuf, target: Watch) -> Result<(), ()> {
    let store = Arc::new(Store::default());
    store
        .reload_authorized_file(&root.join("settings.toml"))
        .map_err(|_| ())?;
    let initial = store.authorized_snapshot().map_err(|_| ())?;
    let next = match target {
        Watch::Page { expected, next } => {
            if expected != initial.settings.page_size
                || expected == next
                || !(1..=16).contains(&next)
            {
                return Err(());
            }
            (next, None)
        }
        Watch::Full(fields) => {
            let settings = full_settings(Some(&initial.settings), &fields)?;
            let encoded = toml::to_string(&settings).map_err(|_| ())?;
            Settings::parse(encoded.as_bytes()).map_err(|_| ())?;
            if settings == initial.settings {
                return Err(());
            }
            (settings.page_size, Some(settings))
        }
    };
    let original = initial.settings.clone();
    let worker = ReloadWorker::spawn_strict(
        store.clone(),
        root.join("settings.toml"),
        Duration::from_millis(50),
    )
    .map_err(|_| ())?;
    println!("watch ready");
    io::stdout().flush().map_err(|_| ())?;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(current) = store.authorized_snapshot() {
            let matches = current.settings.page_size == next.0
                && next
                    .1
                    .as_ref()
                    .is_none_or(|settings| settings == &current.settings);
            if current.revision > initial.revision && matches {
                worker.shutdown().map_err(|_| ())?;
                if initial.settings != original
                    || Arc::ptr_eq(&initial, &current)
                    || store.authorized_snapshot().is_ok()
                    || store.snapshot().map_err(|_| ())?.settings != current.settings
                {
                    return Err(());
                }
                if next.1.is_some() {
                    // The fixture makes exactly one validated replacement.
                    if initial.revision.checked_add(1) != Some(current.revision) {
                        return Err(());
                    }
                    println!("watch observed full settings snapshot; old authorization retired");
                } else {
                    println!("watch observed page_size={}", next.0);
                }
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            worker.shutdown().map_err(|_| ())?;
            return Err(());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

// The opaque ticket represents all validated settings, including whether
// a file was present. It is a conflict check, not a secret or an
// interprocess lock. The caller must still own the single writer lease.
fn ticket(current: Option<&Settings>) -> Result<String, ()> {
    let Some(settings) = current else {
        return Ok("-".into());
    };
    let bytes = toml::to_string(settings).map_err(|_| ())?;
    if bytes.len() > 1024 {
        return Err(());
    }
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes.bytes() {
        write!(encoded, "{byte:02x}").map_err(|_| ())?;
    }
    Ok(encoded)
}

fn appearance_record(current: Option<&Settings>) -> Result<String, ()> {
    use moxu_settings_spike::{Density, HintLevel, Orientation, Theme};
    let defaults = Settings::default();
    let settings = current.unwrap_or(&defaults);
    let orientation = match settings.orientation {
        Orientation::Horizontal => "horizontal",
        Orientation::Vertical => "vertical",
    };
    let theme = match settings.theme {
        Theme::System => "system",
        Theme::Light => "light",
        Theme::Dark => "dark",
    };
    let density = match settings.density {
        Density::Standard => "standard",
        Density::Compact => "compact",
    };
    let hints = match settings.hints {
        HintLevel::Off => "off",
        HintLevel::Basic => "basic",
        HintLevel::Full => "full",
    };
    Ok(format!(
        "{}|{orientation}|{}|{}|{theme}|{density}|{hints}|{}",
        ticket(current)?,
        settings.page_size,
        settings.font_size,
        settings.accent.as_deref().unwrap_or("system"),
    ))
}

fn appearance_settings(current: Option<&Settings>, args: &[String]) -> Result<Settings, ()> {
    use moxu_settings_spike::{Density, HintLevel, Orientation, Theme};
    let [expected, orientation, page, font, theme, density, hints, accent] = args else {
        return Err(());
    };
    if expected != &ticket(current)? {
        return Err(());
    }
    let next = Settings {
        orientation: match orientation.as_str() {
            "horizontal" => Orientation::Horizontal,
            "vertical" => Orientation::Vertical,
            _ => return Err(()),
        },
        page_size: page.parse().map_err(|_| ())?,
        font_size: font.parse().map_err(|_| ())?,
        theme: match theme.as_str() {
            "system" => Theme::System,
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => return Err(()),
        },
        density: match density.as_str() {
            "standard" => Density::Standard,
            "compact" => Density::Compact,
            _ => return Err(()),
        },
        hints: match hints.as_str() {
            "off" => HintLevel::Off,
            "basic" => HintLevel::Basic,
            "full" => HintLevel::Full,
            _ => return Err(()),
        },
        accent: (accent != "system").then(|| accent.clone()),
        ..current.cloned().unwrap_or_default()
    };
    Ok(next)
}

fn save_checked(
    root: &std::path::Path,
    current: Option<&Settings>,
    next: &Settings,
) -> Result<Settings, ()> {
    persistence::save(root, current, next).map_err(|_| ())?;
    let saved = persistence::load(root).map_err(|_| ())?.ok_or(())?;
    if &saved != next {
        return Err(());
    }
    Ok(saved)
}

fn full_record(current: Option<&Settings>) -> Result<String, ()> {
    use moxu_settings_spike::Mode;
    let defaults = Settings::default();
    let settings = current.unwrap_or(&defaults);
    let mode = match settings.mode {
        Mode::Auto => "auto",
        Mode::Zhuyin => "zhuyin",
        Mode::Pinyin => "pinyin",
        Mode::English => "english",
    };
    Ok(format!(
        "{}|{mode}|{}|{}",
        appearance_record(current)?,
        settings.learning,
        settings.translation,
    ))
}

fn full_settings(current: Option<&Settings>, args: &[String]) -> Result<Settings, ()> {
    use moxu_settings_spike::Mode;
    if args.len() != 11 {
        return Err(());
    }
    let mut next = appearance_settings(current, &args[..8])?;
    next.mode = match args[8].as_str() {
        "auto" => Mode::Auto,
        "zhuyin" => Mode::Zhuyin,
        "pinyin" => Mode::Pinyin,
        "english" => Mode::English,
        _ => return Err(()),
    };
    next.learning = args[9].parse().map_err(|_| ())?;
    next.translation = args[10].parse().map_err(|_| ())?;
    Ok(next)
}

fn run() -> Result<(), ()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or(())?);
    let root = root.canonicalize().map_err(|_| ())?;
    if !root.is_dir() {
        return Err(());
    }
    let command = args.next().ok_or(())?;
    let number = |arg: Option<std::ffi::OsString>| -> Result<u8, ()> {
        arg.ok_or(())?.to_str().ok_or(())?.parse().map_err(|_| ())
    };
    if command == "watch-page" {
        let expected = number(args.next())?;
        let next = number(args.next())?;
        if args.next().is_some() {
            return Err(());
        }
        return watch(root, Watch::Page { expected, next });
    }
    if command == "watch-full" {
        let fields = args
            .take(12)
            .map(|arg| arg.into_string().map_err(|_| ()))
            .collect::<Result<Vec<_>, _>>()?;
        return watch(root, Watch::Full(fields));
    }
    let current = persistence::load(&root).map_err(|_| ())?;
    if command == "read-full" {
        if args.next().is_some() {
            return Err(());
        }
        println!("{}", full_record(current.as_ref())?);
        return Ok(());
    }
    if command == "save-full" {
        let fields = args
            .take(12)
            .map(|arg| arg.into_string().map_err(|_| ()))
            .collect::<Result<Vec<_>, _>>()?;
        let next = full_settings(current.as_ref(), &fields)?;
        let saved = save_checked(&root, current.as_ref(), &next)?;
        println!("{}", full_record(Some(&saved))?);
        return Ok(());
    }
    if command == "read-appearance" {
        if args.next().is_some() {
            return Err(());
        }
        println!("{}", appearance_record(current.as_ref())?);
        return Ok(());
    }
    if command == "save-appearance" {
        let fields = args
            .take(9)
            .map(|arg| arg.into_string().map_err(|_| ()))
            .collect::<Result<Vec<_>, _>>()?;
        let next = appearance_settings(current.as_ref(), &fields)?;
        let saved = save_checked(&root, current.as_ref(), &next)?;
        println!("{}", appearance_record(Some(&saved))?);
        return Ok(());
    }
    if command == "read" {
        if args.next().is_some() {
            return Err(());
        }
        println!("{}", current.unwrap_or_default().page_size);
        return Ok(());
    }
    if command != "save-page" {
        return Err(());
    }
    let expected = number(args.next())?;
    let page = number(args.next())?;
    if args.next().is_some() || !(1..=16).contains(&page) {
        return Err(());
    }
    let old = current.clone().unwrap_or_default();
    if expected != old.page_size {
        return Err(());
    }
    let next = Settings {
        page_size: page,
        ..old
    };
    persistence::save(&root, current.as_ref(), &next).map_err(|_| ())?;
    if persistence::load(&root).map_err(|_| ())? != Some(next) {
        return Err(());
    }
    println!("{page}");
    Ok(())
}

fn main() {
    if run().is_err() {
        eprintln!("settings operation refused");
        std::process::exit(1);
    }
}
