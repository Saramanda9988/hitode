use adv_shell::{Options, Scaling, Upscaler};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const HELP: &str = "\
Usage: hitode-player [--exe] GAME.exe [options]
       hitode-player --list-fonts

  --wine DIST                  Wine distribution (default: newest ready Hitode runtime)
  --wine-prefix PATH           Wine prefix
  --data-dir PATH              Game data (default: ~/Library/Application Support/LunaBox/hitode-data/<exe-stem>)
  --title TEXT                 Window title (default: executable stem)
  --icon PATH                  Fallback Dock image when the executable has no usable icon
  --codepage auto|932|936|950  Guest code page (default: auto)
  --upscaler MODE              off (default), anime4k, cunny, artcnn, k7
  --scaling MODE               fit (default), integer, stretch
  --font FROM=TO               Map a font family, e.g. '*=Hiragino Sans' (repeatable)
  --font-file PATH             Load a font file (repeatable)
  --font-smoothing auto|on|off
  --cdrom D=PATH               Mount a disc image (repeatable, C is reserved)
  --volume 0..100              Initial volume (default: 100)
  --fast-forward-toggle        Use toggle mode for the fast-forward key
  --show-fps                   Show the top-left FPS overlay on launch
  --lang CODE                  UI language: auto, zh, zh-tw, ja, en (default: auto)
  --no-audio                   Disable game audio
  --d3d9-sm3, --no-code-cache  Compatibility switches; upstream CLI-only
  --width N, --height N        Initial window size in points (default: 960 by 600)
  --list-fonts                 Print installed font families as JSON
  --help, -h                   Show this help";

pub const UPSCALERS: [(&str, Upscaler); 5] = [
    ("Off", Upscaler::Off),
    ("Anime4K", Upscaler::Anime4k),
    ("CuNNy", Upscaler::Cunny),
    ("ArtCNN", Upscaler::Artcnn),
    ("K7", Upscaler::K7),
];
pub const SCALINGS: [(&str, Scaling); 3] = [
    ("Fit", Scaling::Fit),
    ("Integer", Scaling::Integer),
    ("Stretch", Scaling::Stretch),
];

#[derive(Clone, Copy)]
pub struct Playback {
    pub upscaler: Upscaler,
    pub scaling: Scaling,
    pub volume: u8,
    pub toggle: bool,
    pub show_fps: bool,
}

pub struct Game {
    pub options: Options,
    pub exe: PathBuf,
    pub icon: Option<PathBuf>,
    pub wine: PathBuf,
    pub title: String,
    pub lang: Option<String>,
    pub width: u32,
    pub height: u32,
    pub playback: Playback,
}

pub enum Command {
    Help,
    ListFonts,
    Play(Box<Game>),
}

fn discover_wine(support: &Path) -> Result<PathBuf, String> {
    let root = support.join("org.hitode.launcher/runtime");
    let entries = fs::read_dir(&root)
        .map_err(|e| format!("cannot read {}: {e}. Specify --wine DIST", root.display()))?;
    let mut newest = None;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.join(".ready").is_file() {
            let modified = path.metadata().and_then(|m| m.modified()).map_err(|e| {
                format!("cannot read runtime timestamp for {}: {e}", path.display())
            })?;
            newest = newest.max(Some((modified, path)));
        }
    }
    newest.map(|(_, path)| path).ok_or_else(|| {
        format!(
            "no ready Wine distribution in {}. Specify --wine DIST",
            root.display()
        )
    })
}

fn mode<T: Copy>(choices: &[(&str, T)], value: &str, flag: &str) -> Result<T, String> {
    choices
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(value))
        .map(|(_, mode)| *mode)
        .ok_or_else(|| format!("unknown {flag} value: {value}"))
}

fn disc(value: &OsStr) -> Result<(char, PathBuf), String> {
    let bytes = value.as_bytes();
    let equals = bytes
        .iter()
        .position(|&b| b == b'=')
        .ok_or("--cdrom requires D=PATH")?;
    let drive = bytes[..equals]
        .strip_suffix(b":")
        .unwrap_or(&bytes[..equals]);
    let path = &bytes[equals + 1..];
    if drive.len() != 1 || !drive[0].is_ascii_alphabetic() || path.is_empty() {
        return Err("--cdrom requires one drive letter and a disc path".into());
    }
    let letter = char::from(drive[0].to_ascii_uppercase());
    if letter == 'C' {
        return Err("drive C is reserved".into());
    }
    Ok((letter, PathBuf::from(OsStr::from_bytes(path))))
}

pub fn parse(
    mut args: impl Iterator<Item = OsString>,
    home: Option<&Path>,
) -> Result<Command, String> {
    let mut exe = None;
    let mut icon = None;
    let mut wine = None;
    let mut prefix = None;
    let mut data = None;
    let mut title = None;
    let mut lang = None;
    let mut codepage = None;
    let mut families = BTreeMap::new();
    let mut files = Vec::new();
    let mut smoothing = None;
    let mut cdroms = Vec::new();
    let mut audio = true;
    let (mut width, mut height) = (960, 600);
    let mut playback = Playback {
        upscaler: Upscaler::Off,
        scaling: Scaling::Fit,
        volume: 100,
        toggle: false,
        show_fps: false,
    };

    while let Some(arg) = args.next() {
        let flag = arg.to_str().unwrap_or("");
        let mut value = || {
            args.next()
                .filter(|v| !v.is_empty() && !v.as_bytes().starts_with(b"--"))
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        let mut text = || {
            value()?
                .into_string()
                .map_err(|_| format!("{flag} requires UTF-8 text"))
        };
        match flag {
            "--help" | "-h" => return Ok(Command::Help),
            "--list-fonts" => return Ok(Command::ListFonts),
            "--wine" => wine = Some(PathBuf::from(value()?)),
            "--wine-prefix" => prefix = Some(PathBuf::from(value()?)),
            "--data-dir" => data = Some(PathBuf::from(value()?)),
            "--title" => title = Some(text()?),
            "--icon" => icon = Some(PathBuf::from(value()?)),
            "--codepage" => {
                codepage = match text()?.as_str() {
                    "auto" => None,
                    "932" => Some(932),
                    "936" => Some(936),
                    "950" => Some(950),
                    _ => return Err("--codepage expects auto, 932, 936 or 950".into()),
                }
            }
            "--upscaler" => playback.upscaler = mode(&UPSCALERS, &text()?, flag)?,
            "--scaling" => playback.scaling = mode(&SCALINGS, &text()?, flag)?,
            "--font" => {
                let pair = text()?;
                let (from, to) = pair
                    .split_once('=')
                    .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                    .ok_or("--font requires FROM=TO")?;
                families.insert(from.to_owned(), to.to_owned());
            }
            "--font-file" => files.push(PathBuf::from(value()?)),
            "--font-smoothing" => {
                smoothing = match text()?.as_str() {
                    "auto" => None,
                    "on" => Some(true),
                    "off" => Some(false),
                    _ => return Err("--font-smoothing expects auto, on or off".into()),
                }
            }
            "--cdrom" => {
                let mount = disc(&value()?)?;
                if cdroms.iter().any(|(letter, _)| *letter == mount.0) {
                    return Err(format!("drive {} was specified twice", mount.0));
                }
                cdroms.push(mount);
            }
            "--volume" => {
                playback.volume = text()?
                    .parse::<u8>()
                    .ok()
                    .filter(|&v| v <= 100)
                    .ok_or("--volume expects an integer from 0 to 100")?
            }
            "--fast-forward-toggle" => playback.toggle = true,
            "--show-fps" => playback.show_fps = true,
            "--lang" => {
                let code = text()?;
                lang = if code.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(code)
                };
            }
            "--no-audio" => audio = false,
            "--d3d9-sm3" | "--no-code-cache" => {
                eprintln!("hitode-player: {flag} has no public adv-shell setter and is ignored");
            }
            "--width" | "--height" => {
                let dimension = text()?
                    .parse::<u32>()
                    .ok()
                    .filter(|v| (1..=8192).contains(v))
                    .ok_or_else(|| format!("{flag} expects an integer from 1 to 8192"))?;
                if flag == "--width" {
                    width = dimension
                } else {
                    height = dimension
                }
            }
            _ => {
                let path = if flag == "--exe" {
                    value()?
                } else if arg.as_bytes().starts_with(b"-") {
                    return Err(format!("unknown option: {}", arg.to_string_lossy()));
                } else {
                    arg
                };
                if exe.replace(PathBuf::from(path)).is_some() {
                    return Err("specify exactly one game executable".into());
                }
            }
        }
    }

    let exe = exe.ok_or("missing game executable. See --help")?;
    let stem = exe.file_stem().ok_or("game executable needs a filename")?;
    let support = || {
        home.map(|p| p.join("Library/Application Support"))
            .ok_or("set HOME or specify both --data-dir and --wine")
    };
    let title = title.unwrap_or_else(|| stem.to_string_lossy().into_owned());
    let data = match data {
        Some(path) => path,
        None => support()?.join("LunaBox/hitode-data").join(stem),
    };
    let wine = match wine {
        Some(path) => path,
        None => discover_wine(&support()?)?,
    };
    // Wine takes the executable's parent as its game drive and uses paths
    // inside the distribution as symlink targets in the prefix.
    let exe = std::path::absolute(exe).map_err(|e| format!("game executable: {e}"))?;
    let wine = std::path::absolute(wine).map_err(|e| format!("Wine distribution: {e}"))?;
    let mut options = Options::new(exe.clone(), data);
    options.wine_prefix = prefix;
    options.codepage = codepage;
    options.font_families = families;
    options.font_files = files;
    options.font_smoothing = smoothing;
    options.cdroms = cdroms;
    options.audio = audio;
    Ok(Command::Play(Box::new(Game {
        options,
        exe,
        icon,
        wine,
        title,
        lang,
        width,
        height,
        playback,
    })))
}

pub fn fonts_json(names: &[String]) -> String {
    let mut out = String::from("[");
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        for c in name.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\0'..='\u{1f}' => write!(out, "\\u{:04x}", u32::from(c)).unwrap(),
                _ => out.push(c),
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        parse(
            args.iter().map(OsString::from),
            Some(Path::new("/home/test")),
        )
    }

    fn game(args: &[&str]) -> Box<Game> {
        let Command::Play(game) = parse_args(args).unwrap() else {
            panic!("expected a game")
        };
        game
    }

    #[test]
    fn defaults() {
        let g = game(&["a/My Game.exe", "--wine", "dist"]);
        assert_eq!(g.title, "My Game");
        assert_eq!(g.exe, std::path::absolute("a/My Game.exe").unwrap());
        assert_eq!(g.icon, None);
        assert_eq!(g.wine, std::path::absolute("dist").unwrap());
        assert_eq!((g.width, g.height), (960, 600));
        assert_eq!(g.playback.volume, 100);
        assert_eq!(g.playback.upscaler, Upscaler::Off);
        assert_eq!(g.playback.scaling, Scaling::Fit);
        assert!(!g.playback.toggle);
        assert!(!g.playback.show_fps);
        assert_eq!(g.lang, None);
        assert!(g.options.audio);
        assert_eq!(g.options.codepage, None);
    }

    #[test]
    fn overrides_and_repeatable_options() {
        let g = game(&[
            "--exe",
            "a.exe",
            "--wine",
            "dist",
            "--wine-prefix",
            "prefix",
            "--data-dir",
            "data",
            "--title",
            "Novel",
            "--icon",
            "Cover Art.png",
            "--codepage",
            "950",
            "--upscaler",
            "k7",
            "--scaling",
            "integer",
            "--font",
            "*=Hiragino Sans",
            "--font",
            "X=Y",
            "--font-file",
            "a.ttf",
            "--font-file",
            "b.ttf",
            "--font-smoothing",
            "off",
            "--cdrom",
            "d=Disc 1.iso",
            "--cdrom",
            "E:=2.iso",
            "--volume",
            "0",
            "--fast-forward-toggle",
            "--show-fps",
            "--lang",
            "zh-CN",
            "--no-audio",
            "--d3d9-sm3",
            "--no-code-cache",
            "--width",
            "800",
            "--height",
            "480",
        ]);
        assert_eq!(g.options.wine_prefix.as_deref(), Some(Path::new("prefix")));
        assert_eq!(g.options.codepage, Some(950));
        assert_eq!(g.options.font_families["*"], "Hiragino Sans");
        assert_eq!(g.options.font_families["X"], "Y");
        assert_eq!(
            g.options.font_files,
            [PathBuf::from("a.ttf"), PathBuf::from("b.ttf")]
        );
        assert_eq!(
            g.options.cdroms,
            [('D', "Disc 1.iso".into()), ('E', "2.iso".into())]
        );
        assert_eq!(g.options.font_smoothing, Some(false));
        assert!(!g.options.audio && g.playback.toggle && g.playback.show_fps);
        assert_eq!(g.lang.as_deref(), Some("zh-CN"));
        assert_eq!((g.playback.volume, g.width, g.height), (0, 800, 480));
        assert_eq!(g.title, "Novel");
        assert_eq!(g.exe, std::path::absolute("a.exe").unwrap());
        assert_eq!(g.icon.as_deref(), Some(Path::new("Cover Art.png")));
        assert_eq!(g.playback.upscaler, Upscaler::K7);
        assert_eq!(g.playback.scaling, Scaling::Integer);
    }

    #[test]
    fn standalone_commands_and_invalid_values() {
        assert!(matches!(parse_args(&["-h"]), Ok(Command::Help)));
        assert!(matches!(
            parse_args(&["--list-fonts"]),
            Ok(Command::ListFonts)
        ));
        for args in [
            vec!["--volume", "101"],
            vec!["--width", "0"],
            vec!["--font", "=Y"],
            vec!["--cdrom", "C=x"],
            vec!["--cdrom", "DD=x"],
            vec!["--cdrom", "1=x"],
            vec!["--cdrom", "D="],
            vec!["--cdrom", "d=a", "--cdrom", "D=b"],
            vec!["--exe", "another.exe"],
            vec!["--wine"],
            vec!["--icon"],
            vec!["--upscaler", "unknown"],
        ] {
            let mut argv = vec!["g.exe", "--wine", "dist"];
            argv.extend(args);
            assert!(parse_args(&argv).is_err());
        }
    }

    #[test]
    fn discovery_skips_partial_installs_and_uses_directory_mtime() {
        use std::time::{Duration, UNIX_EPOCH};
        let support =
            std::env::temp_dir().join(format!("hitode-player-discovery-{}", std::process::id()));
        let root = support.join("org.hitode.launcher/runtime");
        fs::create_dir_all(&root).unwrap();
        for (name, seconds, ready) in [
            ("z-old", 100, true),
            ("a-new", 200, true),
            ("partial", 300, false),
        ] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            if ready {
                fs::write(dir.join(".ready"), []).unwrap();
            }
            fs::File::open(&dir)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        }
        let discovered = discover_wine(&support);
        fs::remove_dir_all(&support).unwrap();
        assert_eq!(discovered.unwrap(), root.join("a-new"));
    }

    #[test]
    fn json_escapes_controls_and_preserves_unicode() {
        assert_eq!(fonts_json(&[]), "[]");
        assert_eq!(
            fonts_json(&["雪\"\\\n\r\t\0\u{08}\u{0c}\u{1f}".into(), "".into()]),
            r#"["雪\"\\\n\r\t\u0000\u0008\u000c\u001f",""]"#
        );
    }
}
