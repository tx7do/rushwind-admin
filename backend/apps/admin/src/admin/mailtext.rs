//! The notification-domain language tag: the two supported locales and
//! the BCP-47 normalization every per-recipient render goes through.
//! Copy tables live with their consumers (the watermark service, the
//! quota-rejection notice, the monitor alert) — this module carries only
//! the shared locale vocabulary, mirroring the reference `pkg/mailtext`.

/// The notification locales. Values match the frontend locale strings so
/// a stored user preference round-trips verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    ZhCn,
    EnUs,
}

impl Locale {
    pub fn as_str(&self) -> &'static str {
        match self {
            Locale::ZhCn => "zh-CN",
            Locale::EnUs => "en-US",
        }
    }
}

/// The framework default: an unset or unrecognized preference reads as
/// Chinese (same fallback the reference applies for background renders).
pub const DEFAULT_LOCALE: Locale = Locale::ZhCn;

/// Normalizes a stored language tag to a supported locale: the BCP-47
/// base is what matters (`zh`/`zh-TW` → zh-CN, `en`/`en-GB` → en-US);
/// anything else answers `None` and the caller falls back.
pub fn locale_of_tag(tag: &str) -> Option<Locale> {
    let base = tag
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base.as_str() {
        "zh" => Some(Locale::ZhCn),
        "en" => Some(Locale::EnUs),
        _ => None,
    }
}

// ---- transactional copy ----
//
// One exit per transactional email: the senders' bodies come from here,
// never from inline strings at the call sites (the reference doctrine —
// a new transactional event means a new table here, not a new place to
// paste prose). The outbound email is plain text on this side; the
// reference's optional HTML face rides the template table + an HTML
// mailer and stays a declared sender boundary.

/// The password-reset code email (`PASSWORD_RESET_CODE`).
pub fn password_reset_code(locale: Locale, code: &str) -> (String, String) {
    match locale {
        Locale::ZhCn => (
            "RushWind Admin 密码重置验证码".to_string(),
            format!(
                "您的密码重置验证码是：{code}\n\n10 分钟内有效。若非本人操作请忽略本邮件。\n"
            ),
        ),
        Locale::EnUs => (
            "RushWind Admin password reset code".to_string(),
            format!(
                "Your password reset code is {code}.\n\nIt expires in 10 minutes. Ignore this email if you did not request it.\n"
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_normalization_matches_the_reference_table() {
        assert_eq!(locale_of_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(locale_of_tag("zh"), Some(Locale::ZhCn));
        assert_eq!(locale_of_tag("zh_TW"), Some(Locale::ZhCn));
        assert_eq!(locale_of_tag("en-US"), Some(Locale::EnUs));
        assert_eq!(locale_of_tag("en"), Some(Locale::EnUs));
        assert_eq!(locale_of_tag("en-GB"), Some(Locale::EnUs));
        assert_eq!(locale_of_tag("ja-JP"), None);
        assert_eq!(locale_of_tag(""), None);
    }

    #[test]
    fn fallback_is_chinese() {
        assert_eq!(DEFAULT_LOCALE, Locale::ZhCn);
    }
}
