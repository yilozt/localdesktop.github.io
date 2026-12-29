//! Input methods that setup can install and enable for a new desktop.
//!
//! The selected package ids are installed with pacman during setup. Afterwards the engines are
//! selected in their framework: GSettings for IBus, and the profile for Fcitx5.

use super::{
    account::{self, Account},
    process::arch,
    setup::write_file,
};
use serde::Serialize;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Component, Path},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framework {
    Ibus,
    Fcitx5,
}

#[derive(Serialize)]
pub struct InputMethod {
    /// The package name, which is how pacman knows it.
    pub id: &'static str,
    pub name: &'static str,
    /// What it is.
    pub about: &'static str,
    /// The megabytes to download, with its framework.
    pub download: u32,
    #[serde(skip)]
    framework: Framework,
    /// The name of the engine inside the framework.
    #[serde(skip)]
    engine: &'static str,
}

const fn im(
    framework: Framework,
    id: &'static str,
    name: &'static str,
    about: &'static str,
    download: u32,
    engine: &'static str,
) -> InputMethod {
    InputMethod {
        id,
        name,
        about,
        download,
        framework,
        engine,
    }
}

/// In groups, in the order that the setup screen shows them.
pub const INPUT_METHODS: &[(&str, &[InputMethod])] = &[
    (
        "IBus",
        &[
            im(
                Framework::Ibus,
                "ibus-rime",
                "Rime",
                "Chinese and more",
                43,
                "rime",
            ),
            im(
                Framework::Ibus,
                "ibus-libpinyin",
                "Pinyin",
                "Chinese Pinyin",
                20,
                "libpinyin",
            ),
            im(
                Framework::Ibus,
                "ibus-chewing",
                "Chewing",
                "Traditional Chinese",
                35,
                "chewing",
            ),
            im(
                Framework::Ibus,
                "ibus-hangul",
                "Hangul",
                "Korean",
                17,
                "hangul",
            ),
        ],
    ),
    (
        "Fcitx5",
        &[
            im(
                Framework::Fcitx5,
                "fcitx5-rime",
                "Rime",
                "Chinese and more",
                45,
                "rime",
            ),
            im(
                Framework::Fcitx5,
                "fcitx5-chinese-addons",
                "Pinyin",
                "Chinese Pinyin, Wubi and Shuangpin",
                65,
                "pinyin",
            ),
            im(
                Framework::Fcitx5,
                "fcitx5-hangul",
                "Hangul",
                "Korean",
                10,
                "hangul",
            ),
            im(
                Framework::Fcitx5,
                "fcitx5-mozc",
                "Mozc",
                "Japanese",
                25,
                "mozc",
            ),
            im(
                Framework::Fcitx5,
                "fcitx5-unikey",
                "UniKey",
                "Vietnamese",
                10,
                "unikey",
            ),
        ],
    ),
];

/// The packages for the picked input methods, with their framework and toolkit modules.
pub fn packages(ids: &[String]) -> Vec<&'static str> {
    let selected = chosen(ids);
    let mut packages: Vec<_> = selected.iter().map(|it| it.id).collect();
    let has = |framework| selected.iter().any(|it| it.framework == framework);
    if has(Framework::Ibus) && !packages.contains(&"ibus") {
        packages.push("ibus");
    }
    if has(Framework::Fcitx5) {
        for id in ["fcitx5", "fcitx5-gtk", "fcitx5-qt"] {
            if !packages.contains(&id) {
                packages.push(id);
            }
        }
    }
    packages
}

fn chosen(ids: &[String]) -> Vec<&'static InputMethod> {
    let all = INPUT_METHODS.iter().flat_map(|(_, methods)| *methods);
    all.filter(|method| ids.iter().any(|id| id.as_str() == method.id))
        .collect()
}

/// Selects the engines in their frameworks and remembers which framework to start.
pub fn configure(account: &Account, ids: &[String]) -> Result<(), String> {
    let selected = chosen(ids);
    if selected.is_empty() {
        return Ok(());
    }
    let ibus: Vec<_> = selected
        .iter()
        .copied()
        .filter(|it| it.framework == Framework::Ibus)
        .collect();
    let fcitx: Vec<_> = selected
        .iter()
        .copied()
        .filter(|it| it.framework == Framework::Fcitx5)
        .collect();

    if !ibus.is_empty() {
        configure_ibus(account, &ibus)?;
        if ibus.iter().any(|it| it.engine == "rime") {
            write_home_file(
                account,
                ".config/ibus/rime/default.custom.yaml",
                RIME_DEFAULT,
                0o644,
                true,
            )?;
        }
    }
    if !fcitx.is_empty() {
        configure_fcitx(account, &fcitx)?;
        if fcitx.iter().any(|it| it.engine == "rime") {
            write_home_file(
                account,
                ".local/share/fcitx5/rime/default.custom.yaml",
                RIME_DEFAULT,
                0o644,
                true,
            )?;
        }
    }

    // Both frameworks can be installed, but the desktop starts one of them. IBus wins if both are
    // selected, as it is the one that works through the Wayland input method in our compositor.
    let active = if !ibus.is_empty() { "ibus" } else { "fcitx5" };
    write_file(
        "etc/localdesktop/input-method",
        format!("{active}\n"),
        0o644,
    );
    Ok(())
}

fn configure_ibus(account: &Account, methods: &[&'static InputMethod]) -> Result<(), String> {
    let mut engines = vec!["xkb:us::eng"];
    for method in methods {
        if !engines.contains(&method.engine) {
            engines.push(method.engine);
        }
    }
    let list = engines
        .iter()
        .map(|it| format!("'{it}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!(
        "dbus-run-session -- gsettings set org.freedesktop.ibus.general preload-engines \"[{list}]\" &&
        dbus-run-session -- gsettings set org.freedesktop.ibus.general engines-order \"[{list}]\""
    );
    let output = arch(&script, Some(account))
        .output()
        .map_err(|error| format!("Couldn't run gsettings for IBus: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    Err(errors
        .lines()
        .last()
        .unwrap_or("IBus didn't accept the engines")
        .trim()
        .to_string())
}

fn configure_fcitx(account: &Account, methods: &[&'static InputMethod]) -> Result<(), String> {
    let mut engines = Vec::new();
    for method in methods {
        if !engines.contains(&method.engine) {
            engines.push(method.engine);
        }
    }
    let default = engines.first().copied().unwrap_or("keyboard-us");
    let mut profile =
        format!("[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM={default}\n\n");
    let items = std::iter::once("keyboard-us").chain(engines.iter().copied());
    for (index, engine) in items.enumerate() {
        profile += &format!("[Groups/0/Items/{index}]\nName={engine}\nLayout=\n\n");
    }
    profile += "[GroupOrder]\n0=Default\n";
    write_home_file(account, ".config/fcitx5/profile", &profile, 0o644, false)
}

const RIME_DEFAULT: &str = r#"patch:
  schema_list:
    - schema: luna_pinyin_simp
    - schema: luna_pinyin
    - schema: terra_pinyin
"#;

/// Writes a file in the user's home, creating its folders as the user. With `keep`, an existing
/// file is the user's and stays.
fn write_home_file(
    account: &Account,
    relative: &str,
    content: &str,
    mode: u32,
    keep: bool,
) -> Result<(), String> {
    let home = account.home_dir();
    let file = home.join(relative);
    if keep && file.exists() {
        return Ok(());
    }
    if fs::read(&file).ok().as_deref() == Some(content.as_bytes()) {
        return Ok(());
    }
    let parent = Path::new(relative)
        .parent()
        .ok_or_else(|| format!("{relative} has no folder"))?;
    let mut folder = home;
    for part in parent.components() {
        let Component::Normal(part) = part else {
            continue;
        };
        folder.push(part);
        if !folder.exists() {
            fs::create_dir(&folder)
                .map_err(|error| format!("Couldn't make {}: {error}", folder.display()))?;
            account::own(&folder, 0o755, account.uid)
                .map_err(|error| format!("Couldn't own {}: {error}", folder.display()))?;
        }
    }
    fs::write(&file, content)
        .map_err(|error| format!("Couldn't write {}: {error}", file.display()))?;
    fs::set_permissions(&file, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("Couldn't set the mode of {}: {error}", file.display()))?;
    account::own(&file, mode, account.uid)
        .map_err(|error| format!("Couldn't own {}: {error}", file.display()))?;
    Ok(())
}
