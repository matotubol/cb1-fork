//! Single-owner TV session. The skin sees display fields and indices only.
use std::{
    fs,
    io::{self, BufRead, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

use serde::Deserialize;
use serde_json::{Value, json};

mod browse;
mod cards;
mod shelves;

use crate::{Client, Error, Result, Subscription};
use browse::Browser;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Start,
    Login {
        username: String,
        password: String,
    },
    Retry,
    Logout,
    Add {
        name: String,
    },
    Select {
        index: usize,
    },
    Leave,
    Load {
        tab: Tab,
        #[serde(default)]
        row: usize,
        #[serde(default)]
        refresh: bool,
    },
    Search {
        query: String,
        series: bool,
    },
    Collections {
        key: String,
    },
    Bookmark {
        key: String,
        revision: u64,
        index: Option<usize>,
        name: Option<String>,
    },
    Preview,
    Poster {
        index: usize,
        #[serde(default)]
        preview: bool,
        #[serde(default)]
        wash: bool,
    },
    ShowPoster,
    Season {
        index: usize,
    },
    Open {
        index: usize,
    },
    Refresh {
        index: usize,
    },
    Back,
    Current,
    Play {
        index: usize,
    },
    Progress {
        position: i64,
        duration: i64,
        ended: bool,
        stop: bool,
    },
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Tab {
    Movies,
    Series,
    Library,
    Search,
}

struct Session {
    client: Client,
    browser: Browser,
}

/// Serve one Kodi instance through private pipes. Only an explicit login
/// command may provide a password. EOF ends ownership of the profile.
pub fn serve(
    dir: &Path,
    legacy: Option<&Path>,
    input: impl BufRead,
    mut output: impl Write,
) -> io::Result<()> {
    let mut session: Option<Session> = None;
    for line in input.lines() {
        let reply = match serde_json::from_str::<Command>(&line?) {
            Ok(command) => match &mut session {
                Some(active) => active.handle(command),
                None => match Session::open(dir, legacy) {
                    Ok(opened) => session.insert(opened).handle(command),
                    Err(error) => failure(error),
                },
            },
            Err(_) => failure(Error::Unsupported),
        };
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
    Ok(())
}

fn failure(error: Error) -> Value {
    let mut reply = json!({"screen":"error"});
    report(&mut reply, error, false);
    reply
}

fn report(reply: &mut Value, error: Error, expired: bool) {
    let code = match error {
        Error::Credentials => "credentials",
        Error::Login if expired => "expired",
        Error::Login => "login",
        Error::Inactive => "inactive",
        Error::Backup => "backup",
        Error::Access => "access",
        Error::Wait(seconds) => {
            reply["seconds"] = json!(seconds);
            "wait"
        }
        Error::Network => "network",
        Error::Status(_) => "status",
        Error::Response => "response",
        Error::Profile => "profile",
        Error::ProfileName => "profile_name",
        Error::CollectionName => "collection_name",
        Error::LibraryChanged => "library_changed",
        Error::Busy => "busy",
        Error::Agent => "agent",
        Error::NoStream => "no_stream",
        Error::Helper => "helper",
        _ => "unsupported",
    };
    reply["error"] = json!(code);
}

impl Session {
    fn open(dir: &Path, legacy: Option<&Path>) -> Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| Error::Profile)?;
        if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(Error::Profile);
        }
        if let Some(legacy) = legacy
            && let Ok(source) = legacy.canonicalize()
            && dir.canonicalize().map_err(|_| Error::Profile)? == source
        {
            return Err(Error::Profile);
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| Error::Profile)?;
        let mut client =
            Client::open_client(dir, &dir.join("cache"), None, legacy)?;
        client.set_default_collection("Pozrieť neskôr")?;
        Ok(Self::new(client))
    }

    fn new(client: Client) -> Self {
        Self { client, browser: Browser::default() }
    }

    fn handle(&mut self, command: Command) -> Value {
        let expired = self.client.signed_in();
        let result = self.apply(command);
        // A provider rejection takes precedence over any page or artwork.
        if self.client.profile().is_none()
            || self.client.cached_subscription()
                == Some(Subscription::Inactive)
        {
            self.browser = Browser::default();
        }
        let mut reply = match result {
            Ok(Some(reply)) => return reply,
            _ => self.view().unwrap_or_else(failure),
        };
        if let Err(error) = result {
            report(&mut reply, error, expired);
        }
        reply
    }

    fn apply(&mut self, command: Command) -> Result<Option<Value>> {
        let c = &mut self.client;
        match command {
            Command::Start if c.signed_in() && !c.ready() => {
                // Even with the private opt-in set, boot can only read an
                // existing backup. Creation requires Login or Retry.
                let create = std::mem::take(&mut c.settings.create_backup);
                let result = c.finish_sign_in();
                c.settings.create_backup = create;
                result
            }
            Command::Start => Ok(()),
            Command::Login { username, password } => {
                c.sign_in(&username, password)
            }
            Command::Retry if c.signed_in() => c.finish_sign_in(),
            Command::Retry => Ok(()),
            Command::Logout => c.sign_out(),
            Command::Add { name } if c.ready() => c.add_profile(&name),
            Command::Select { index } if c.ready() => {
                c.select_profile(index)?;
                self.browser = Browser::default();
                Ok(())
            }
            Command::Leave => {
                c.leave_profile();
                Ok(())
            }
            Command::Poster { .. } if c.profile().is_none() => {
                return Ok(Some(json!({})));
            }
            cmd if c.ready()
                && c.profile().is_some()
                && c.cached_subscription() != Some(Subscription::Inactive) =>
            {
                return self.browser.apply(c, cmd);
            }
            _ => Err(Error::Unsupported),
        }?;
        Ok(None)
    }

    fn view(&self) -> Result<Value> {
        let c = &self.client;
        if !c.signed_in() {
            return Ok(json!({"screen":"login"}));
        }
        if c.cached_subscription() == Some(Subscription::Inactive) {
            return Ok(json!({"screen":"retry","error":"inactive"}));
        }
        if !c.ready() {
            return Ok(json!({"screen":"retry"}));
        }
        if let Some(viewer) = c.profile() {
            return self.browser.view(c, viewer.name());
        }
        let profiles: Vec<_> = c
            .profiles()?
            .iter()
            .map(|p| json!({"name":p.name(),"color":p.color()}))
            .collect();
        Ok(json!({"screen":"profiles","profiles":profiles}))
    }
}

#[cfg(test)]
pub(super) fn scripted(client: Client) -> impl FnMut(Value) -> Value {
    let mut session = Session::new(client);
    move |request| session.handle(serde_json::from_value(request).unwrap())
}
