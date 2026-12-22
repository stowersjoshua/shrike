//! What others keep here and only they understand.

use crate::error::Result;
use crate::record::run;
use crate::tx::Tx;

impl Tx<'_> {
    /// How far a feed was read, or any other notes of the sync engine. Commit it together with
    /// the rows it stands for.
    pub fn set_feed(&mut self, name: &str, state: &str) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO feed VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET state = ?2",
            [name, state],
        )?;
        Ok(())
    }

    /// Small state of the interface. The value is JSON owned by the caller.
    pub fn save_local(&mut self, key: &str, value: &str) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO local_value VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            [key, value],
        )?;
        Ok(())
    }
}
