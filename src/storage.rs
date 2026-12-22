//! Windows filesystem adapter. Hold the single-instance lock until the last
//! outstanding transaction finishes, even when a connection is cancelled.
use crate::{application::Store, jobs::Records};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{BufWriter, Write},
    path::PathBuf,
};

pub struct JsonStore {
    dir: PathBuf,
    _lock: fs::File,
}

impl JsonStore {
    pub fn open(dir: PathBuf) -> Result<Self> {
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("agent.lock"))?;
        lock.try_lock().context("agent already running")?;
        Ok(Self { dir, _lock: lock })
    }
}

impl Store for JsonStore {
    fn load(&self) -> Result<Records> {
        let file = self.dir.join("state.json");
        if !file.try_exists()? {
            return Ok(Records::default());
        }
        // Even 192 fully escaped 8 KiB payloads fit below 10 MiB.
        ensure!(
            file.metadata()?.len() <= 12 * 1024 * 1024,
            "ledger too large"
        );
        Ok(serde_json::from_slice(&fs::read(file)?)?)
    }
    fn save(&mut self, records: &Records) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        {
            let mut writer = BufWriter::with_capacity(64 * 1024, tmp.as_file_mut());
            serde_json::to_writer(&mut writer, records)?;
            writer.flush()?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist(self.dir.join("state.json"))?;
        Ok(())
    }
}
