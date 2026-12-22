use crate::{Error, Result};
use cokencio_domain::{Catalog, Rules};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default, alias = "sync_folder")]
    pub import_folder: Option<PathBuf>,
    pub auto_listen: bool,
    #[serde(default = "smart_paste_default")]
    pub smart_paste: bool,
    pub initial_view: View,
    pub detail_columns: u8,
    pub volume_percent: u8,
    pub tones: Tones,
    pub warning_minutes: Vec<u32>,
    pub audio_interval_seconds: u8,
    pub mute_all: bool,
    pub pause_warnings: bool,
    #[serde(default)]
    pub speech_alerts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piper_executable: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piper_model: Option<PathBuf>,
    pub colors: Colors,
    pub sync: SyncConfig,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}

fn smart_paste_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum View {
    Resumida,
    Detallada,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tones {
    pub principal: Option<String>,
    pub auxiliar: Option<String>,
    pub ayudante: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Colors {
    pub action: String,
    pub imminent: String,
    pub accelerated: String,
    pub normal: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    pub enabled: bool,
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        let colors = [
            &self.colors.action,
            &self.colors.imminent,
            &self.colors.accelerated,
            &self.colors.normal,
        ];
        if !(2..=5).contains(&self.detail_columns)
            || !(10..=100).contains(&self.volume_percent)
            || !(1..=5).contains(&self.audio_interval_seconds)
            || self.warning_minutes.contains(&0)
            || colors.iter().any(|color| {
                color.len() != 7
                    || !color.starts_with('#')
                    || !color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            })
        {
            return Err(Error::Invalid("invalid local preferences"));
        }
        Ok(())
    }
}

pub struct ExternalFiles {
    directory: PathBuf,
}

impl ExternalFiles {
    pub fn prepare_directory(directory: &Path) -> Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        Ok(())
    }

    pub fn initialize(directory: impl Into<PathBuf>, defaults: &Path) -> Result<Self> {
        let result = Self {
            directory: directory.into(),
        };
        Self::prepare_directory(&result.directory)?;
        for (name, template) in [
            ("config.json", "config.example.json"),
            ("catalogo_es_mx.json", "catalogo_es_mx.json"),
            ("reglas_juego.json", "reglas_juego.json"),
        ] {
            let target = result.directory.join(name);
            if target.try_exists()? {
                continue;
            }
            let bytes = fs::read(defaults.join(template))?;
            match name {
                "config.json" => serde_json::from_slice::<Config>(&bytes)?.validate()?,
                "catalogo_es_mx.json" => {
                    serde_json::from_slice::<Catalog>(&bytes)?;
                }
                _ => serde_json::from_slice::<Rules>(&bytes)?.validate()?,
            }
            atomic_write_bytes(&target, &bytes, false)?;
        }
        Ok(result)
    }

    pub fn load_config(&self) -> Result<Config> {
        let config: Config = read_json(&self.directory.join("config.json"))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        config.validate()?;
        write_json(&self.directory.join("config.json"), config)
    }

    pub fn load_catalog(&self) -> Result<Catalog> {
        read_json(&self.directory.join("catalogo_es_mx.json"))
    }

    pub fn save_catalog(&self, catalog: &Catalog) -> Result<()> {
        write_json(&self.directory.join("catalogo_es_mx.json"), catalog)
    }

    pub fn load_rules(&self) -> Result<Rules> {
        let rules: Rules = read_json(&self.directory.join("reglas_juego.json"))?;
        rules.validate()?;
        Ok(rules)
    }

    // Retain extension fields even if the current version of the domain does not use them.
    pub fn save_rules(&self, document: &Value) -> Result<()> {
        serde_json::from_value::<Rules>(document.clone())?.validate()?;
        write_json(&self.directory.join("reglas_juego.json"), document)
    }
}

pub(crate) fn decode_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    Ok(serde_json::from_slice(bytes)?)
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    decode_json(&fs::read(path)?)
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    atomic_write_bytes(path, &serde_json::to_vec_pretty(value)?, true)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    if replace {
        temporary.persist(path).map_err(|e| e.error)?;
    } else if let Err(error) = temporary.persist_noclobber(path) {
        if error.error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error.error.into());
        }
    }
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Portable application data. Credentials remain in the platform vault.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FullBackup {
    pub data: crate::Backup,
    pub config: Config,
    pub catalog: Catalog,
    pub rules: Value,
}

impl ExternalFiles {
    pub fn export_full_backup(&self, database: &crate::Database, path: &Path) -> Result<()> {
        let backup = FullBackup {
            data: database.backup()?,
            config: self.load_config()?,
            catalog: self.load_catalog()?,
            rules: read_json(&self.directory.join("reglas_juego.json"))?,
        };
        serde_json::from_value::<Rules>(backup.rules.clone())?.validate()?;
        write_json(path, &backup)
    }

    /// Preferences are destination-local. Use this option explicitly when restoring
    /// them on the same machine or after adjusting paths for a different machine.
    pub fn import_full_backup(
        &self,
        database: &mut crate::Database,
        path: &Path,
        restore_preferences: bool,
    ) -> Result<()> {
        let mut backup: FullBackup = read_json(path)?;
        backup.config.validate()?;
        let rules: Rules = serde_json::from_value(backup.rules.clone())?;
        rules.validate()?;
        database.restore(backup.data, &rules)?;
        self.save_rules(&backup.rules)?;
        self.save_catalog(&backup.catalog)?;
        if restore_preferences {
            backup.config.sync.enabled = false;
            self.save_config(&backup.config)?;
        }
        Ok(())
    }
}
