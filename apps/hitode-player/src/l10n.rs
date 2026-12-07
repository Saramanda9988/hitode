//! Lightweight UI localization matching adv-launcher's playback phrasing.

use objc2_foundation::NSLocale;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    ZhHans,
    ZhHant,
    Ja,
    En,
}

impl Language {
    pub fn from_tag(tag: &str) -> Option<Self> {
        let lower = tag.trim().to_ascii_lowercase().replace('_', "-");
        if lower.is_empty() || lower == "auto" {
            return None;
        }
        if lower.starts_with("zh") {
            if lower.contains("hant")
                || lower.contains("-tw")
                || lower.contains("-hk")
                || lower.contains("-mo")
            {
                Some(Self::ZhHant)
            } else {
                Some(Self::ZhHans)
            }
        } else if lower.starts_with("ja") {
            Some(Self::Ja)
        } else if lower.starts_with("en") {
            Some(Self::En)
        } else {
            None
        }
    }

    pub fn detect(explicit: Option<&str>) -> Self {
        if let Some(lang) = explicit.and_then(Self::from_tag) {
            return lang;
        }
        let preferred = NSLocale::preferredLanguages();
        for item in preferred.iter() {
            if let Some(lang) = Self::from_tag(&item.to_string()) {
                return lang;
            }
        }
        if let Ok(env_lang) = std::env::var("LANG")
            && let Some(lang) = Self::from_tag(&env_lang)
        {
            return lang;
        }
        Self::En
    }

    pub fn strings(self) -> &'static Strings {
        match self {
            Self::ZhHans => &ZH_HANS,
            Self::ZhHant => &ZH_HANT,
            Self::Ja => &JA,
            Self::En => &EN,
        }
    }
}

pub struct Strings {
    pub pause: &'static str,
    pub pause_tooltip: &'static str,
    pub resume: &'static str,
    pub upscaling: &'static str,
    pub off: &'static str,
    pub display: &'static str,
    pub scale_int: &'static str,
    pub scale_fit: &'static str,
    pub scale_stretch: &'static str,
    pub fast_forward: &'static str,
    pub ff_hold: &'static str,
    pub ff_toggle: &'static str,
    pub volume: &'static str,
    pub mute: &'static str,
    pub unmute: &'static str,
    pub show_fps: &'static str,
    pub perf_hud: &'static str,
    pub frame_time: &'static str,
    pub disc_drive: &'static str,
    pub swap_disc: &'static str,
    pub mount_disc_title: &'static str,
    pub send_text_row: &'static str,
    pub send_text_placeholder: &'static str,
    pub send: &'static str,
    pub reveal_in_finder: &'static str,
    pub quit_game: &'static str,
    pub quit_confirm_title: &'static str,
    pub quit_confirm_body: &'static str,
    pub cancel: &'static str,
    pub quit: &'static str,
    pub confirm_exit_in_game: &'static str,
    pub back_to_game: &'static str,
    pub force_quit: &'static str,
    pub force_quit_confirm: &'static str,
    pub menu_game: &'static str,
    pub menu_display: &'static str,
    pub menu_window: &'static str,
    pub menu_pause_resume: &'static str,
    pub menu_mute_toggle: &'static str,
    pub menu_perf_detail: &'static str,
    pub menu_fullscreen: &'static str,
    pub session_prefix: &'static str,
    pub session_suffix: &'static str,
}

impl Strings {
    pub fn session_minutes(&self, minutes: u64) -> String {
        format!("{}{minutes}{}", self.session_prefix, self.session_suffix)
    }
}

static ZH_HANS: Strings = Strings {
    pause: "暂停",
    pause_tooltip: "暂停菜单 (⌘.)",
    resume: "继续",
    upscaling: "超分辨率",
    off: "关闭",
    display: "画面",
    scale_int: "整数倍",
    scale_fit: "适应",
    scale_stretch: "拉伸",
    fast_forward: "快进键",
    ff_hold: "按住",
    ff_toggle: "切换",
    volume: "音量",
    mute: "静音",
    unmute: "取消静音",
    show_fps: "帧率显示",
    perf_hud: "性能浮层（点击展开或收起）",
    frame_time: "帧时间",
    disc_drive: "光盘 (D:)",
    swap_disc: "更换光盘…",
    mount_disc_title: "在 D: 驱挂载光盘镜像",
    send_text_row: "输入文字…",
    send_text_placeholder: "输入要发送到游戏的文字",
    send: "发送",
    reveal_in_finder: "在访达中显示",
    quit_game: "退出游戏",
    quit_confirm_title: "退出游戏？",
    quit_confirm_body: "未在游戏内保存的进度会丢失",
    cancel: "取消",
    quit: "退出",
    confirm_exit_in_game: "请在游戏内确认退出",
    back_to_game: "返回游戏",
    force_quit: "强制结束",
    force_quit_confirm: "强制结束游戏？",
    menu_game: "游戏",
    menu_display: "显示",
    menu_window: "窗口",
    menu_pause_resume: "暂停 / 继续",
    menu_mute_toggle: "静音 / 取消静音",
    menu_perf_detail: "展开性能详情",
    menu_fullscreen: "切换全屏",
    session_prefix: "本次 ",
    session_suffix: " 分钟",
};

static ZH_HANT: Strings = Strings {
    pause: "暫停",
    pause_tooltip: "暫停選單 (⌘.)",
    resume: "繼續",
    upscaling: "超解析度",
    off: "關閉",
    display: "畫面",
    scale_int: "整數倍",
    scale_fit: "符合",
    scale_stretch: "延展",
    fast_forward: "快轉鍵",
    ff_hold: "按住",
    ff_toggle: "切換",
    volume: "音量",
    mute: "靜音",
    unmute: "取消靜音",
    show_fps: "幀率顯示",
    perf_hud: "效能浮層（點擊展開或收起）",
    frame_time: "幀時間",
    disc_drive: "光碟 (D:)",
    swap_disc: "更換光碟…",
    mount_disc_title: "在 D: 光碟機掛載光碟映像",
    send_text_row: "輸入文字…",
    send_text_placeholder: "輸入要傳送到遊戲的文字",
    send: "傳送",
    reveal_in_finder: "在 Finder 中顯示",
    quit_game: "結束遊戲",
    quit_confirm_title: "結束遊戲？",
    quit_confirm_body: "未在遊戲內儲存的進度會遺失",
    cancel: "取消",
    quit: "結束",
    confirm_exit_in_game: "請在遊戲內確認結束",
    back_to_game: "返回遊戲",
    force_quit: "強制結束",
    force_quit_confirm: "強制結束遊戲？",
    menu_game: "遊戲",
    menu_display: "顯示",
    menu_window: "視窗",
    menu_pause_resume: "暫停 / 繼續",
    menu_mute_toggle: "靜音 / 取消靜音",
    menu_perf_detail: "展開效能詳情",
    menu_fullscreen: "切換全螢幕",
    session_prefix: "本次 ",
    session_suffix: " 分鐘",
};

static JA: Strings = Strings {
    pause: "一時停止",
    pause_tooltip: "一時停止メニュー (⌘.)",
    resume: "再開",
    upscaling: "超解像",
    off: "オフ",
    display: "画面",
    scale_int: "整数倍",
    scale_fit: "フィット",
    scale_stretch: "引き伸ばす",
    fast_forward: "早送りキー",
    ff_hold: "長押し",
    ff_toggle: "切替",
    volume: "音量",
    mute: "ミュート",
    unmute: "ミュート解除",
    show_fps: "FPS 表示",
    perf_hud: "パフォーマンス表示（クリックで切替）",
    frame_time: "フレーム時間",
    disc_drive: "ディスク (D:)",
    swap_disc: "ディスクを交換…",
    mount_disc_title: "ドライブ D: にディスクをマウント",
    send_text_row: "文字を入力…",
    send_text_placeholder: "ゲームへ送信する文字を入力",
    send: "送信",
    reveal_in_finder: "Finder で表示",
    quit_game: "ゲームを終了",
    quit_confirm_title: "ゲームを終了しますか？",
    quit_confirm_body: "セーブしていない進行状況は失われます",
    cancel: "キャンセル",
    quit: "終了",
    confirm_exit_in_game: "ゲーム内で終了を確認してください",
    back_to_game: "ゲームに戻る",
    force_quit: "強制終了",
    force_quit_confirm: "ゲームを強制終了しますか？",
    menu_game: "ゲーム",
    menu_display: "表示",
    menu_window: "ウインドウ",
    menu_pause_resume: "一時停止 / 再開",
    menu_mute_toggle: "ミュート / 解除",
    menu_perf_detail: "詳細パフォーマンス表示",
    menu_fullscreen: "フルスクリーン切替",
    session_prefix: "今回 ",
    session_suffix: " 分",
};

static EN: Strings = Strings {
    pause: "Pause",
    pause_tooltip: "Pause menu (⌘.)",
    resume: "Resume",
    upscaling: "Upscaling",
    off: "Off",
    display: "Display",
    scale_int: "Integer",
    scale_fit: "Fit",
    scale_stretch: "Stretch",
    fast_forward: "Fast-forward",
    ff_hold: "Hold",
    ff_toggle: "Toggle",
    volume: "Volume",
    mute: "Mute",
    unmute: "Unmute",
    show_fps: "Show FPS",
    perf_hud: "Performance overlay (click to expand)",
    frame_time: "Frame time",
    disc_drive: "Disc (D:)",
    swap_disc: "Swap disc…",
    mount_disc_title: "Mount disc in drive D:",
    send_text_row: "Send text…",
    send_text_placeholder: "Text to send to the game",
    send: "Send",
    reveal_in_finder: "Reveal in Finder",
    quit_game: "Quit Game",
    quit_confirm_title: "Quit game?",
    quit_confirm_body: "Unsaved progress in the game will be lost",
    cancel: "Cancel",
    quit: "Quit",
    confirm_exit_in_game: "Confirm exit in the game",
    back_to_game: "Back to Game",
    force_quit: "Force Quit",
    force_quit_confirm: "Force quit game?",
    menu_game: "Game",
    menu_display: "Display",
    menu_window: "Window",
    menu_pause_resume: "Pause / Resume",
    menu_mute_toggle: "Mute / Unmute",
    menu_perf_detail: "Detailed Performance HUD",
    menu_fullscreen: "Toggle Full Screen",
    session_prefix: "Session ",
    session_suffix: " min",
};

#[cfg(test)]
mod tests {
    use super::Language;

    #[test]
    fn parses_language_tags() {
        assert_eq!(Language::from_tag("zh-CN"), Some(Language::ZhHans));
        assert_eq!(Language::from_tag("zh_Hans_CN"), Some(Language::ZhHans));
        assert_eq!(Language::from_tag("zh-TW"), Some(Language::ZhHant));
        assert_eq!(Language::from_tag("zh-Hant-HK"), Some(Language::ZhHant));
        assert_eq!(Language::from_tag("ja-JP"), Some(Language::Ja));
        assert_eq!(Language::from_tag("en_US.UTF-8"), Some(Language::En));
        assert_eq!(Language::from_tag("auto"), None);
    }
}
