//! Provenance for generated titles; an explicit rename always opts out.
use super::Store;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutomaticTitle {
    pub title: String,
    pub user_messages: usize,
}
impl Store {
    pub fn automatic_title(&self, id: i64) -> Result<Option<AutomaticTitle>, String> {
        self.setting(&format!("automatic-title:{id}"))?
            .map(|v| serde_json::from_str::<Option<AutomaticTitle>>(&v).map_err(|e| e.to_string()))
            .transpose()
            .map(Option::flatten)
    }
    /// First-prompt fallback. Unknown existing names are never assumed automatic.
    pub fn seed_automatic_title(
        &self,
        id: i64,
        placeholder: &str,
        seed: &str,
        user_messages: usize,
    ) -> Result<bool, String> {
        if self.setting(&format!("automatic-title:{id}"))?.is_some() {
            return Ok(false);
        }
        if !self.replace_title(id, placeholder, seed)? {
            return Ok(false);
        }
        self.save_setting(
            &format!("automatic-title:{id}"),
            &serde_json::to_string(&AutomaticTitle {
                title: seed.into(),
                user_messages,
            })
            .map_err(|e| e.to_string())?,
        )?;
        Ok(true)
    }
    pub fn replace_automatic_title(
        &self,
        id: i64,
        expected: &str,
        title: &str,
        user_messages: usize,
    ) -> Result<bool, String> {
        if self
            .automatic_title(id)?
            .is_none_or(|s| s.title != expected)
        {
            return Ok(false);
        }
        if !self.replace_title(id, expected, title)? {
            return Ok(false);
        }
        self.save_setting(
            &format!("automatic-title:{id}"),
            &serde_json::to_string(&AutomaticTitle {
                title: title.into(),
                user_messages,
            })
            .map_err(|e| e.to_string())?,
        )?;
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_titles_refresh_but_explicit_names_including_identical_names_opt_out() {
        let db = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = db.create("codex", "/work").unwrap();
        assert!(db
            .seed_automatic_title(session.id, &session.title, "Initial goal", 1)
            .unwrap());
        assert!(db
            .replace_automatic_title(session.id, "Initial goal", "Changed focus", 3)
            .unwrap());
        assert_eq!(
            db.automatic_title(session.id)
                .unwrap()
                .unwrap()
                .user_messages,
            3
        );
        db.title(session.id, "Changed focus").unwrap();
        assert!(!db
            .replace_automatic_title(session.id, "Changed focus", "Late rename", 5)
            .unwrap());
        assert_eq!(db.sessions().unwrap()[0].title, "Changed focus");
        assert!(db.automatic_title(session.id).unwrap().is_none());
        assert!(!db
            .replace_automatic_title(session.id, "Unknown imported name", "Unsafe guess", 10)
            .unwrap());
    }
}
