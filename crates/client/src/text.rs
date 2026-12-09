//! The client's texts in English and Indonesian, chosen from the Windows
//! display language (`FEATHERDESK_LANG=en|id` overrides it). Logs stay in
//! English.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

/// The language for a Windows UI language id and an optional override.
pub fn lang_from(ui_lang: u16, env: Option<&str>) -> Lang {
    match env.map(str::to_ascii_lowercase).as_deref() {
        Some("en") => return Lang::En,
        Some("id") => return Lang::Id,
        _ => {}
    }
    // The primary language is the low 10 bits; 0x21 is Indonesian.
    if ui_lang & 0x3FF == 0x21 { Lang::Id } else { Lang::En }
}

/// This process's language (read once).
pub fn lang() -> Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    *LANG.get_or_init(|| {
        let ui = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        lang_from(ui, std::env::var("FEATHERDESK_LANG").ok().as_deref())
    })
}

/// The fixed texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum T {
    Connecting,
    TellCode,
    RestartAdmin,
    Restarting,
    Report,
    Stop,
    Retrying,
    WantsControl,
    DontAllow,
    Allow,
    Deny,
    NoServer,
}

impl T {
    #[cfg(test)]
    pub const ALL: &[T] = &[
        T::Connecting,
        T::TellCode,
        T::RestartAdmin,
        T::Restarting,
        T::Report,
        T::Stop,
        T::Retrying,
        T::WantsControl,
        T::DontAllow,
        T::Allow,
        T::Deny,
        T::NoServer,
    ];
}

pub fn tr(lang: Lang, t: T) -> &'static str {
    use Lang::*;
    match (t, lang) {
        (T::Connecting, En) => "Connecting to the server…",
        (T::Connecting, Id) => "Menghubungkan ke server…",
        (T::TellCode, En) => "Tell this code to the person helping you.",
        (T::TellCode, Id) => "Berikan kode ini kepada orang yang membantu Anda.",
        (T::RestartAdmin, En) => "Restart as administrator",
        (T::RestartAdmin, Id) => "Jalankan sebagai admin",
        (T::Restarting, En) => "Restarting as administrator…",
        (T::Restarting, Id) => "Memulai ulang sebagai administrator…",
        (T::Report, En) => "Report",
        (T::Report, Id) => "Laporkan",
        (T::Stop, En) => "Stop",
        (T::Stop, Id) => "Hentikan",
        (T::Retrying, En) => "Can't reach the server, retrying…",
        (T::Retrying, Id) => "Tidak dapat menghubungi server, mencoba lagi…",
        (T::WantsControl, En) => "wants to see and control this computer.",
        (T::WantsControl, Id) => "ingin melihat dan mengendalikan komputer ini.",
        (T::DontAllow, En) => "Don't allow people you don't know.",
        (T::DontAllow, Id) => "Jangan izinkan orang yang tidak Anda kenal.",
        (T::Allow, En) => "Allow",
        (T::Allow, Id) => "Izinkan",
        (T::Deny, En) => "Deny",
        (T::Deny, Id) => "Tolak",
        (T::NoServer, En) => "This copy of featherdesk has no server set. Ask the person who gave it to you for the right copy.",
        (T::NoServer, Id) => "Salinan featherdesk ini belum memiliki server. Mintalah salinan yang benar kepada orang yang memberikannya.",
    }
}

/// How old the controller's GitHub account is, for the request dialog.
pub fn age_text(lang: Lang, days: u32) -> String {
    match lang {
        Lang::En => {
            let plural = |n: u32, unit: &str| if n == 1 { format!("1 {unit}") } else { format!("{n} {unit}s") };
            if days < 30 {
                format!("new account ({} old)", plural(days, "day"))
            } else if days < 365 {
                format!("account {} old", plural(days / 30, "month"))
            } else {
                format!("account {} old", plural(days / 365, "year"))
            }
        }
        Lang::Id => {
            if days < 30 {
                format!("akun baru (berumur {days} hari)")
            } else if days < 365 {
                format!("akun berumur {} bulan", days / 30)
            } else {
                format!("akun berumur {} tahun", days / 365)
            }
        }
    }
}

pub fn waiting_for(lang: Lang, login: &str) -> String {
    match lang {
        Lang::En => format!("Waiting for @{login} to connect…"),
        Lang::Id => format!("Menunggu @{login} tersambung…"),
    }
}

pub fn viewing(lang: Lang, login: &str) -> String {
    match lang {
        Lang::En => format!("@{login} is viewing your screen"),
        Lang::Id => format!("@{login} sedang melihat layar Anda"),
    }
}

pub fn session_error(lang: Lang, err: &str) -> String {
    match lang {
        Lang::En => format!("The session ended with an error:
{err}"),
        Lang::Id => format!("Sesi berakhir karena kesalahan:
{err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_from_windows_language() {
        assert_eq!(lang_from(0x0421, None), Lang::Id); // id-ID
        assert_eq!(lang_from(0x0409, None), Lang::En); // en-US
        assert_eq!(lang_from(0x0407, None), Lang::En); // de-DE: not translated
    }

    #[test]
    fn env_overrides_windows_language() {
        assert_eq!(lang_from(0x0409, Some("id")), Lang::Id);
        assert_eq!(lang_from(0x0421, Some("EN")), Lang::En);
        assert_eq!(lang_from(0x0421, Some("fr")), Lang::Id); // unknown value: ignored
    }

    #[test]
    fn every_text_has_both_languages() {
        for &t in T::ALL {
            assert!(!tr(Lang::En, t).is_empty() && !tr(Lang::Id, t).is_empty(), "{t:?}");
        }
        assert_eq!(T::ALL.len(), 12);
    }

    #[test]
    fn age_text_both_languages() {
        assert_eq!(age_text(Lang::En, 3), "new account (3 days old)");
        assert_eq!(age_text(Lang::En, 1), "new account (1 day old)");
        assert_eq!(age_text(Lang::En, 150), "account 5 months old");
        assert_eq!(age_text(Lang::En, 40), "account 1 month old");
        assert_eq!(age_text(Lang::En, 1100), "account 3 years old");
        assert_eq!(age_text(Lang::En, 400), "account 1 year old");
        assert_eq!(age_text(Lang::Id, 3), "akun baru (berumur 3 hari)");
        assert_eq!(age_text(Lang::Id, 150), "akun berumur 5 bulan");
        assert_eq!(age_text(Lang::Id, 400), "akun berumur 1 tahun");
    }

    #[test]
    fn formatted_texts() {
        assert_eq!(viewing(Lang::Id, "octo"), "@octo sedang melihat layar Anda");
        assert_eq!(viewing(Lang::En, "octo"), "@octo is viewing your screen");
        assert_eq!(waiting_for(Lang::En, "octo"), "Waiting for @octo to connect…");
        assert_eq!(waiting_for(Lang::Id, "octo"), "Menunggu @octo tersambung…");
        assert_eq!(session_error(Lang::Id, "x"), "Sesi berakhir karena kesalahan:\nx");
    }
}
