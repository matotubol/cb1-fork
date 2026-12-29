//! Explicit maintenance of the shared catalog and the private shelf snapshots.
use rusqlite::params;

use crate::{Client, Result, SearchKind, Shelf};

#[cfg(test)]
mod tests;

type Legacy = (Vec<u8>, [u8; 32], u64);

fn remote_list(owner: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    format!("remotes/{}", URL_SAFE_NO_PAD.encode(owner))
}

impl Client {
    /// Persist the active viewer's approved device digests and Unix
    /// deadlines. Retire a legacy single-device record atomically so a
    /// removed phone cannot reappear when the list becomes empty.
    pub fn remember_remotes(
        &self,
        grants: &[([u8; 32], u64)],
        names: &[([u8; 32], String)],
    ) -> Result<()> {
        let owner = self.owner()?;
        let tx = self.db.0.unchecked_transaction()?;
        let list = remote_list(&owner);
        // Keep the old grant format readable by the rollback client.
        // The labels have no authority over access or expiration.
        self.db.save(&list, &grants)?;
        self.db.save(&format!("{list}/names"), &names)?;
        if let Some((user, _, _)) =
            self.db.load::<Option<Legacy>>("remote")?.flatten()
            && user == owner
        {
            tx.execute("DELETE FROM profile WHERE name='remote'", [])?;
        }
        Ok(tx.commit()?)
    }

    /// Optional display labels for the signed-in viewer's remotes.
    pub fn remote_names(&self) -> Result<Vec<([u8; 32], String)>> {
        if !self.signed_in() {
            return Ok(Vec::new());
        }
        let list = remote_list(&self.owner()?);
        Ok(self.db.load(&format!("{list}/names"))?.unwrap_or_default())
    }

    /// Keep a previously paired phone valid through the upgrade. Each
    /// signed-in account on this TV has its own list of remotes.
    pub fn remembered_remotes(&self) -> Result<Vec<([u8; 32], u64)>> {
        if !self.signed_in() {
            return Ok(Vec::new());
        }
        let owner = self.owner()?;
        if let Some(grants) = self.db.load(&remote_list(&owner))? {
            return Ok(grants);
        }
        let saved = self.db.load::<Option<Legacy>>("remote")?.flatten();
        Ok(match saved {
            Some((user, key, until)) if user == owner => vec![(key, until)],
            _ => Vec::new(),
        })
    }

    /// Number of stored titles. Series includes its individual episodes.
    pub fn catalog_count(&self, kind: SearchKind) -> Result<usize> {
        self.catalog.count(kind)
    }

    /// Remove one category from the shared catalog and invalidate this
    /// profile's corresponding shelf snapshots. Keep the other category,
    /// saved playback positions, credentials and downloaded artwork.
    pub fn clear_catalog(&self, kind: SearchKind) -> Result<()> {
        let (first, last) = match kind {
            SearchKind::Movies => (Shelf::NewMovies, Shelf::TrendingMovies),
            SearchKind::Series => (Shelf::NewSeries, Shelf::TrendingSeries),
        };
        let tx = self.db.0.unchecked_transaction()?;
        let slots = params![first as i64, last as i64];
        // Several shelves can point at the same response. Never invalidate
        // a page still in use by the category the viewer decided to keep.
        tx.execute(
            "DELETE FROM pages WHERE key IN (
               SELECT page FROM shelf_pages WHERE slot BETWEEN ?1 AND ?2
               EXCEPT SELECT page FROM shelf_pages WHERE slot NOT BETWEEN ?1 AND ?2
             )",slots,
        )?;
        for table in ["shelf_pages", "shelf_members", "shelf_posters"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE slot BETWEEN ?1 AND ?2"),
                slots,
            )?;
        }
        if kind == SearchKind::Movies {
            tx.execute("DELETE FROM new_movies", [])?;
        }
        tx.execute(
            "DELETE FROM artwork WHERE key NOT IN (
                SELECT art FROM shelf_members WHERE art IS NOT NULL
                UNION SELECT poster FROM shelf_posters
                UNION SELECT poster FROM new_movies WHERE poster IS NOT NULL)",
            [],
        )?;
        // Directory snapshots can repopulate the catalog without a fetch.
        // Drop just menus for this category, leaving fresh stream lists alone.
        let mut expired = Vec::new();
        {
            let mut query = tx.prepare(
                "SELECT key,response FROM later_pages
                 WHERE json_type(CAST(response AS TEXT),'$.menu')='array'",
            )?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let data: serde_json::Value =
                    serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)
                        .map_err(|_| crate::Error::Profile)?;
                if data["menu"].as_array().is_some_and(|items| {
                    items.iter().any(|entry| {
                        crate::catalog::category(entry) == Some(kind)
                    })
                }) {
                    expired.push(row.get::<_, Vec<u8>>(0)?);
                }
            }
        }
        for key in expired {
            tx.execute("DELETE FROM later_pages WHERE key=?", [key])?;
        }
        self.catalog.clear(kind)?;
        Ok(tx.commit()?)
    }
}
