//! The settings saved on this machine: `config.json` in [`crate::default_home`], a JSON object of
//! names and values that the CLI writes and every program here reads.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::{fs, io};

use crate::shared::endpoints::Endpoint;
use crate::{Error, default_home, local};

pub type Settings = BTreeMap<String, String>;

/// Where `endpoint` is: `flag`, else the environment, else the saved setting, else its default.
pub fn address(endpoint: &Endpoint, flag: Option<String>) -> Result<String, Error> {
    let saved = load(&default_home())?.remove(endpoint.name);
    endpoint.resolve(flag, |name| std::env::var(name).ok(), saved).map_err(Error::Local)
}

/// What is saved in `home`; no file is no settings, and one that cannot be read is an error.
pub fn load(home: &Path) -> Result<Settings, Error> {
    let path = home.join("config.json");
    match fs::read(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Settings::new()),
        text => text
            .and_then(|text| serde_json::from_slice(&text).map_err(io::Error::from))
            .map_err(|e| Error::Local(format!("{}: {e}", path.display()))),
    }
}

/// Replace the file whole.
pub fn save(home: &Path, settings: &Settings) -> Result<(), Error> {
    let (tmp, path) = (home.join("config.json.tmp"), home.join("config.json"));
    let go = || -> io::Result<()> {
        local::private_dir(home)?;
        let mut file = local::open_private(&tmp, fs::OpenOptions::new().write(true).create(true).truncate(true))?;
        file.write_all(&serde_json::to_vec_pretty(settings)?)?;
        drop(file);
        fs::rename(&tmp, &path)
    };
    go().map_err(|e| Error::Local(format!("{}: {e}", path.display())))
}
