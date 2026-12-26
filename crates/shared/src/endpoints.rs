//! The one place that spells out a teamofsilicons.com address. Programs call `backend.<app>`;
//! people open pages at `<app>`.
//!
//! An address goes by one name everywhere: `--accounts-backend-url` as a flag,
//! `SILICON_ACCOUNTS_BACKEND_URL` in the environment and `accounts-backend-url` as a saved
//! setting, believed in that order, and only then the default.

pub struct Endpoint {
    pub name: &'static str,
    pub default: &'static str,
    /// The variable of earlier versions. It is not read, but whoever still relies on it hears so,
    /// instead of being sent to the default address without a word.
    was: Option<&'static str>,
}

pub const BACKEND: Endpoint = Endpoint {
    name: "spacestation-backend-url",
    default: "https://backend.spacestation.teamofsilicons.com",
    was: Some("SPACE_STATION_URL"),
};
pub const PAGES: Endpoint =
    Endpoint { name: "spacestation-url", default: "https://spacestation.teamofsilicons.com", was: Some("SS_ORIGIN") };
pub const ACCOUNTS_BACKEND: Endpoint = Endpoint {
    name: "accounts-backend-url",
    default: "https://backend.accounts.teamofsilicons.com",
    was: Some("SILICON_ACCOUNTS_URL"),
};
/// Where people look after their account. Only ever shown to them.
pub const ACCOUNTS_PAGES: Endpoint =
    Endpoint { name: "accounts-url", default: "https://accounts.teamofsilicons.com", was: None };

/// Where people read about the command line.
pub const DOCS: &str = "https://spacestation.teamofsilicons.com/docs/cli";

impl Endpoint {
    /// `accounts-backend-url` in the environment: `SILICON_ACCOUNTS_BACKEND_URL`.
    pub fn var(&self) -> String {
        format!("SILICON_{}", self.name.to_uppercase().replace('-', "_"))
    }

    /// The address to use, given the flag, a way to read the environment, and the saved setting.
    pub fn resolve(
        &self,
        flag: Option<String>,
        env: impl Fn(&str) -> Option<String>,
        saved: Option<String>,
    ) -> Result<String, String> {
        let given = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
        let var = self.var();
        let chosen = given(flag).or_else(|| given(env(&var)));
        if let Some(old) = self.was
            && chosen.is_none()
            && given(env(old)).is_some()
        {
            return Err(format!("{old} is now called {var}; set that instead"));
        }
        let url = chosen.or(given(saved)).unwrap_or_else(|| self.default.into());
        checked(&url).map_err(|why| format!("{}: {why}", self.name))
    }
}

/// `url` without its trailing slash, if credentials may be sent there: `https`, or this machine.
pub fn checked(url: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    let (scheme, rest) = url.split_once("://").unwrap_or_default();
    let authority = rest.split('/').next().unwrap_or_default();
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    let here = matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost");
    let odd = |b: u8| b.is_ascii_control() || matches!(b, b' ' | b'@' | b'\\' | b'?' | b'#');
    if host.is_empty() || url.bytes().any(odd) || !(scheme == "https" || scheme == "http" && here) {
        return Err(format!("{url:?} is not an address like https://example.com or http://localhost:8080"));
    }
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_the_flag_then_the_variable_then_the_saved_setting_then_the_default() {
        let some = |v: &str| Some(v.to_owned());
        let env = |name: &str| (name == "SILICON_ACCOUNTS_BACKEND_URL").then(|| "https://env.example/".to_owned());
        let none = |_: &str| None;
        for (flag, var, saved, expected) in [
            (some("https://flag.example"), true, some("https://saved.example"), "https://flag.example"),
            (some(" "), true, some("https://saved.example"), "https://env.example"),
            (None, false, some("https://saved.example"), "https://saved.example"),
            (None, false, None, "https://backend.accounts.teamofsilicons.com"),
        ] {
            let got = if var {
                ACCOUNTS_BACKEND.resolve(flag, env, saved)
            } else {
                ACCOUNTS_BACKEND.resolve(flag, none, saved)
            };
            assert_eq!(got.as_deref(), Ok(expected));
        }
    }

    #[test]
    fn an_old_name_is_refused_and_never_followed() {
        let old = |name: &str| (name == "SPACE_STATION_URL").then(|| "https://space.example".to_owned());
        let refused = BACKEND.resolve(None, old, Some("https://saved.example".into())).unwrap_err();
        assert_eq!(refused, "SPACE_STATION_URL is now called SILICON_SPACESTATION_BACKEND_URL; set that instead");
        assert_eq!(
            BACKEND.resolve(Some("https://new.example".into()), old, None).as_deref(),
            Ok("https://new.example")
        );
    }

    #[test]
    fn only_https_or_this_machine() {
        for good in [
            "https://example.com",
            "https://example.com:8443/station",
            "http://localhost:8080",
            "http://127.0.0.1",
            "http://[::1]:8080",
            "http://station.localhost:3000",
        ] {
            assert_eq!(checked(&format!("{good}/")).as_deref(), Ok(good));
        }
        for bad in [
            "http://example.com",
            "http://localhost.example.com",
            "http://localhost@example.com",
            "http://localhost:8080@example.com",
            "http://example.com\\@localhost",
            "http://example.com#@localhost",
            "ftp://localhost",
            "https://",
            "https://:443",
            "example.com",
            "https://a.example/?b=c",
            "https://a.example\r\nx: y",
            "",
        ] {
            assert!(checked(bad).is_err(), "{bad:?} was accepted");
        }
    }
}
