use std::num::NonZeroU32;

use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::http::Request;
use url::Url;

use crate::{Client, Error, Result, Settings, VERSION, cache::Database};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct State {
    rejected: bool,
    pub(super) tv_user: Option<String>,
    ready: bool,
    account: Option<(u64, Subscription)>,
    pub(super) uid: String,
    pub(super) account_key: String,
    pub(super) session: String,
    // Reuse the approved sc.json across restarts and Kra session renewal.
    pub(super) token: String,
    updated: String,
    pending_backup: bool,
}

impl State {
    pub(super) fn load(
        db: &Database,
        settings: &Settings,
        tv: bool,
    ) -> Result<Self> {
        let mut state: Self = db.load("auth")?.unwrap_or_default();
        if state.uid.is_empty() {
            let mut random = [0; 32];
            SystemRandom::new()
                .fill(&mut random)
                .map_err(|_| Error::Profile)?;
            for (i, b) in random.into_iter().enumerate() {
                if matches!(i, 8 | 12 | 16 | 20) {
                    state.uid.push('-');
                }
                state.uid.push(
                    b"0123456789abcdefghijklmnopqrstuvwxyz"
                        [usize::from(b % 36)] as char,
                );
            }
            db.save("auth", &state)?;
        }
        if tv {
            // A partial or damaged saved record cannot grant access. A
            // resumed session may still recover the approved Kra backup.
            if !valid_token(&state.token)
                && (state.ready || !state.token.is_empty())
            {
                // A previously approved but unreadable token needs a
                // backup read even if creation was explicitly enabled.
                state.token.clear();
                state.pending_backup = true;
                state.ready = false;
            }
            if state.tv_user.is_none() {
                // Older clients keyed the session by a local verifier.
                // Match it once without submitting the file credentials.
                if !settings.password.is_empty()
                    && !settings.username.is_empty()
                    && state.account_key
                        == Self::verifier(
                            &state.uid,
                            &settings.username,
                            &settings.password,
                        )
                {
                    state.adopt(&settings.username);
                } else {
                    state.tv_user = Some(String::new());
                }
                db.save("auth", &state)?;
            }
            return Ok(state);
        }
        if settings.username.trim().is_empty() || settings.password.is_empty()
        {
            return Ok(Self { uid: state.uid, ..Self::default() });
        }
        let account_key =
            Self::verifier(&state.uid, &settings.username, &settings.password);
        if state.account_key != account_key {
            state = Self { uid: state.uid, account_key, ..Self::default() };
            db.save("auth", &state)?;
        }
        Ok(state)
    }

    fn adopt(&mut self, username: &str) {
        self.tv_user = Some(username.into());
        self.account_key = format!("tv/{username}");
        self.ready = !self.token.is_empty() && !self.pending_backup;
    }

    fn verifier(uid: &str, username: &str, password: &str) -> String {
        // Local credential-change detection only. The plugin's checksum is
        // never sent, so a salted verifier can replace its MD5 setting.
        let mut key = [0; 32];
        let salt = format!("{}:{}", uid, username);
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(100_000).expect("positive iteration count"),
            salt.as_bytes(),
            password.as_bytes(),
            &mut key,
        );
        STANDARD.encode(key)
    }
}

/// Kra account status as reported by user/info.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Subscription {
    /// Kra reports no subscription.
    Inactive,
    /// An active subscription, with the remaining days when supplied.
    Active(Option<u32>),
}

pub(super) fn file_url(link: &str) -> Result<Url> {
    let url = Url::parse(link).map_err(|_| Error::Backup)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .host_str()
            .is_some_and(|h| h == "kra.sk" || h.ends_with(".kra.sk"))
    {
        return Err(Error::Backup);
    }
    Ok(url)
}

fn valid_token(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_graphic())
}

fn token(text: &str) -> Result<String> {
    let text = text.trim();
    if !valid_token(text) {
        return Err(Error::Backup);
    }
    Ok(text.into())
}

pub(super) fn denied(data: &Value) -> bool {
    ["error", "status", "code"].iter().any(|key| {
        let v = &data[key];
        v == 401 || v == "401" || v == 403 || v == "403"
    })
}

impl Client {
    /// Name of the signed-in Kra account.
    pub fn username(&self) -> Option<&str> {
        self.signed_in().then_some(&self.settings.username)
    }

    /// Was initial subscription and Stream Cinema setup completed?
    pub fn ready(&self) -> bool {
        self.signed_in()
            && self.state.ready
            && !self.state.pending_backup
            && valid_token(&self.state.token)
    }

    /// Submit once, then discard the password even if the request fails.
    pub fn sign_in(&mut self, username: &str, password: String) -> Result<()> {
        let username = username.trim();
        if username.is_empty()
            || password.is_empty()
            || username.chars().any(char::is_control)
        {
            return Err(Error::Credentials);
        }
        if self.signed_in() || self.state.tv_user.is_none() {
            return Err(Error::Unsupported);
        }
        self.check_wait()?;
        self.settings.username = username.into();
        if self.state.tv_user.as_deref() == Some("")
            && !self.state.account_key.is_empty()
            && self.state.account_key
                == State::verifier(&self.state.uid, username, &password)
        {
            self.state.adopt(username);
            self.db.save("auth", &self.state)?;
            if self.signed_in() {
                return if self.ready() {
                    Ok(())
                } else {
                    self.finish_sign_in()
                };
            }
        }
        self.settings.password = password;
        if self.state.tv_user.as_deref() != Some(username) {
            self.state = State {
                uid: self.state.uid.clone(),
                tv_user: Some(username.into()),
                account_key: format!("tv/{username}"),
                ..State::default()
            };
        }
        // An older version could leave a rejected Kra ID on disk.
        self.state.session.clear();
        self.state.rejected = false;
        let result = self.subscription();
        self.settings.password = String::new();
        if result? == Subscription::Inactive {
            return Err(Error::Inactive);
        }
        self.finish_sign_in()
    }

    /// Retry an interrupted setup using the accepted Kra session.
    pub fn finish_sign_in(&mut self) -> Result<()> {
        if !self.signed_in() {
            return Err(Error::Login);
        }
        if self.cached_subscription() == Some(Subscription::Inactive) {
            self.account = None;
            self.state.account = None;
        }
        self.authorize()?;
        self.state.ready = true;
        self.db.save("auth", &self.state)
    }

    /// Forget the local session while preserving the device and libraries.
    pub fn sign_out(&mut self) -> Result<()> {
        self.account = None;
        self.viewer = None;
        self.settings.username.clear();
        self.settings.password = String::new();
        self.state = State {
            uid: self.state.uid.clone(),
            tv_user: Some(String::new()),
            ..State::default()
        };
        self.db.save("auth", &self.state)?;
        self.db.0.execute("DELETE FROM later_pages", [])?;
        Ok(())
    }

    fn kra(&mut self, route: &str, mut data: Value) -> Result<Value> {
        if !self.state.session.is_empty() {
            data["session_id"] = json!(self.state.session);
        }
        let req = Request::post(format!("https://api.kra.sk/api/{route}"))
            .header("Content-Type", "application/json");
        let body = serde_json::to_vec(&data).map_err(|_| Error::Profile)?;
        match self.json(req, body) {
            Err(Error::Status(401 | 403)) => self.expired(),
            Ok(data) if denied(&data) => self.expired(),
            other => other,
        }
    }

    /// A rejected or interrupted sign-in must be retried explicitly.
    pub fn needs_sign_in(&self) -> bool {
        self.state.rejected
    }

    /// Retry after an explicit user selection. A healthy session is reused.
    pub fn sign_in_again(&mut self) -> Result<Subscription> {
        if self.needs_sign_in() {
            self.check_wait()?;
            self.state.session.clear();
            self.state.rejected = false;
        }
        self.subscription()
    }

    /// The last successful subscription check, without any network I/O.
    pub fn cached_subscription(&self) -> Option<Subscription> {
        if !self.signed_in() {
            return None;
        }
        self.account.or_else(|| {
            let (time, status) = self.state.account?;
            (self.transport.now().checked_sub(time)? < 3600).then_some(status)
        })
    }

    /// Check credentials and subscription once per browser session, on
    /// demand. This does not create, change or download the SC backup.
    pub fn subscription(&mut self) -> Result<Subscription> {
        if let Some(account) = self.cached_subscription() {
            self.account = Some(account);
            return Ok(account);
        }
        if !self.configured() {
            return Err(Error::Credentials);
        }
        self.check_wait()?;
        if self.needs_sign_in() {
            return Err(Error::Login);
        }
        if self.state.session.is_empty() {
            // Reserve this attempt durably. A crash or lost response must
            // never turn opening another folder into a second sign-in.
            self.state.rejected = true;
            self.db.save("auth", &self.state)?;
            let login = self.kra("user/login", json!({"data":{
                "username":self.settings.username,"password":self.settings.password
            }}))?;
            let Some(session) = login["session_id"].as_str().filter(|s| {
                !s.trim().is_empty()
                    && *s != "False"
                    && login.get("error").is_none()
            }) else {
                return Err(Error::Login);
            };
            self.state.rejected = false;
            self.state.session = session.into();
            self.db.save("auth", &self.state)?;
        }
        let info = self.kra("user/info", json!({}))?;
        let data = &info["data"];
        if info.get("error").is_some()
            || data.get("subscribed_until").is_none()
        {
            // A transient API error is neither a failed password nor a
            // confirmed subscription expiry. Keep both tokens intact.
            return Err(Error::Response);
        }
        let until = &data["subscribed_until"];
        let days = data["days_left"]
            .as_u64()
            .and_then(|d| u32::try_from(d).ok())
            .or_else(|| data["days_left"].as_str()?.parse().ok());
        let status = if until.is_null()
            || until == false
            || until == ""
            || until == 0
        {
            Subscription::Inactive
        } else {
            Subscription::Active(days)
        };
        self.state.account = Some((self.transport.now(), status));
        self.db.save("auth", &self.state)?;
        self.account = Some(status);
        Ok(status)
    }

    pub(super) fn sc_denied<T>(&mut self) -> Result<T> {
        // A rejected SC token needs a fresh read of the provider backup.
        // Kra session expiry alone must never trigger that read.
        self.state.token.clear();
        self.expired()
    }

    pub(super) fn expired<T>(&mut self) -> Result<T> {
        self.viewer = None;
        self.state.session.clear();
        self.state.ready = false;
        self.account = None;
        self.state.account = None;
        self.state.rejected = true;
        self.db.save("auth", &self.state)?;
        self.db.0.execute("DELETE FROM later_pages", [])?;
        Err(Error::Login)
    }

    pub(super) fn authorize(&mut self) -> Result<()> {
        if !self.configured() {
            return Err(Error::Credentials);
        }
        if !self.settings.kodi_user_agent.starts_with("Kodi/")
            || !self
                .settings
                .kodi_user_agent
                .bytes()
                .all(|b| b == b' ' || b.is_ascii_graphic())
        {
            return Err(Error::Agent);
        }
        if self.subscription()? == Subscription::Inactive {
            return Err(Error::Inactive);
        }
        if self.state.token.is_empty() || self.state.pending_backup {
            if let Some(existing) = self.backup()? {
                self.state.token = existing;
                self.state.pending_backup = false;
                self.db.save("auth", &self.state)?;
            } else if self.settings.create_backup && !self.state.pending_backup
            {
                self.create_backup()?;
            } else {
                return Err(Error::Backup);
            }
        }
        if self.state.updated != VERSION {
            let url = self.prepare(
                "/auth/token/update",
                &[("krt", &self.state.session), ("token", &self.state.token)],
            )?;
            // Sc.get_auth_token attempts this only once per add-on version,
            // even on failure. Never discard a manually approved token.
            self.check_wait()?;
            self.state.updated = VERSION.into();
            self.db.save("auth", &self.state)?;
            let response = match self
                .json(self.sc_request(Request::post(url)), Vec::new())
            {
                Err(Error::Status(401 | 403)) => return self.sc_denied(),
                Ok(data) if denied(&data) => return self.sc_denied(),
                result => result?,
            };
            if response.get("error").is_some() {
                return Err(Error::Access);
            }
        }
        Ok(())
    }

    fn backup(&mut self) -> Result<Option<String>> {
        let listing = self.kra(
            "file/list",
            json!({"data":{"parent":null,"filter":"sc.json"}}),
        )?;
        if listing.get("error").is_some() {
            return Err(Error::Backup);
        }
        let files = listing["data"].as_array().ok_or(Error::Backup)?;
        let Some(file) = files.iter().find(|f| f["name"] == "sc.json") else {
            if files.iter().any(|f| !f["name"].is_string()) {
                return Err(Error::Backup);
            }
            return Ok(None);
        };
        let id = file["ident"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Error::Backup)?;
        let download =
            self.kra("file/download", json!({"data":{"ident":id}}))?;
        // Use the provider's assigned server directly. Never probe a
        // different host or race servers for this tiny backup.
        let url =
            file_url(download["data"]["link"].as_str().ok_or(Error::Backup)?)?;
        let response = self.send(Request::get(url.as_str()), Vec::new())?;
        let text =
            std::str::from_utf8(response.body()).map_err(|_| Error::Backup)?;
        token(text).map(Some)
    }

    fn create_backup(&mut self) -> Result<()> {
        let url =
            self.prepare("/auth/token", &[("krt", &self.state.session)])?;
        // Even a lost response may have minted a new token. From here on
        // only an exact backup read can recover an interrupted creation.
        self.check_wait()?;
        self.state.pending_backup = true;
        self.db.save("auth", &self.state)?;
        let result =
            self.json(self.sc_request(Request::post(url)), Vec::new())?;
        if result.get("error").is_some() {
            return Err(Error::Access);
        }
        self.state.token =
            token(result["token"].as_str().ok_or(Error::Access)?)?;
        self.state.updated = VERSION.into();
        self.db.save("auth", &self.state)?;

        let file = self.kra(
            "file/create",
            json!({"data":{"name":"sc.json"},"shared":false}),
        )?;
        if file["error"] == 1205 {
            self.state.token = self.backup()?.ok_or(Error::Backup)?;
        } else {
            if file.get("error").is_some() {
                return Err(Error::Backup);
            }
            let data = &file["data"];
            let ident = data["ident"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Error::Backup)?;
            let link = file_url(data["link"].as_str().ok_or(Error::Backup)?)?;
            let req = Request::post(link.as_str())
                .header("Tus-Resumable", "1.0.0")
                .header(
                    "Upload-Metadata",
                    format!("ident {}", STANDARD.encode(ident)),
                )
                .header("Upload-Length", "32");
            let result = self.send(req, Vec::new())?;
            if result.status() != 201 {
                return Err(Error::Backup);
            }
            let path = result
                .headers()
                .get("Location")
                .and_then(|v| v.to_str().ok())
                .filter(|s| s.starts_with('/'))
                .ok_or(Error::Backup)?;
            let req = Request::patch(format!("https://upload.kra.sk{path}"))
                .header("Tus-Resumable", "1.0.0")
                .header("Upload-Offset", "0")
                .header("Content-Type", "application/offset+octet-stream");
            if self.send(req, self.state.token.as_bytes().to_vec())?.status()
                != 204
            {
                return Err(Error::Backup);
            }
        }
        self.state.pending_backup = false;
        self.db.save("auth", &self.state)
    }
}
