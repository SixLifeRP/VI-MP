//! The server's web pages (`http`), on a thread of their own (docs/SERVER-THREADS.md): info.json, the client files, and
//! the requests resources answer. It has what the sync and the scripts last said, and waits for neither.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vimp_server::http::{self, Http, Picture, Reply};
use vimp_server::stream::StreamIndex;
use vimp_server::{Core, FileIndex};

use crate::scripting::{self, ToScripts};

/// How often the connections are looked at when no resource answers one.
const POLL: Duration = Duration::from_millis(5);

/// What the pages say of the core, as of its last tick.
#[derive(Default)]
pub struct Info {
    players: Vec<(u16, String, i64)>,
    chat_commands: Vec<String>,
    chat: bool,
    files: Arc<FileIndex>,
    stream: Arc<StreamIndex>,
}

impl Info {
    pub fn of(core: &Core) -> Info {
        Info {
            players: core.player_ids().into_iter().map(|id| (id, core.player_shown_name(id).unwrap_or("").to_string(), core.player_ping(id))).collect(),
            chat_commands: core.chat_commands(),
            chat: core.features().chat,
            files: core.file_index(),
            stream: core.stream_index(),
        }
    }

    /// Whether the files it serves are still the core's: a game told of a new one asks for it at once.
    pub fn has_files_of(&self, core: &Core) -> bool {
        Arc::ptr_eq(&self.files, &core.file_index()) && Arc::ptr_eq(&self.stream, &core.stream_index())
    }
}

/// What never changes while the server runs.
pub struct Fixed {
    pub min_client: Option<String>,
    pub allow_mods: bool,
    pub allowed_files: Vec<String>,
    pub max: usize,
    pub hostname: String,
    pub password: Option<String>,
    pub icon: Option<Arc<Picture>>,
    pub banner: Option<Arc<Picture>>,
    /// What info.json shows without scripts.
    pub public: Vec<(String, String)>,
}

/// The scripts' end of it: what they say of themselves, and where the requests for resources go.
pub struct Handlers {
    pub info: Box<dyn Fn() -> Arc<scripting::Info> + Send>,
    pub to: Sender<ToScripts>,
}

pub fn start(mut http: Http, core: Arc<Mutex<Arc<Info>>>, fixed: Fixed, scripts: Option<Handlers>, replies: Receiver<Vec<Reply>>) -> std::io::Result<()> {
    std::thread::Builder::new().name("web".into()).spawn(move || loop {
        http.poll(|| {
            let core = core.lock().unwrap().clone();
            let scripts = scripts.as_ref().map(|s| (s.info)());
            http::Info {
                version: env!("CARGO_PKG_VERSION").to_string(),
                min_client: fixed.min_client.clone(),
                allow_mods: fixed.allow_mods,
                allowed_files: fixed.allowed_files.clone(),
                max: fixed.max,
                hostname: fixed.hostname.clone(),
                players: core.players.clone(),
                resources: scripts.as_ref().map(|s| s.resources.clone()).unwrap_or_default(),
                vars: scripts.as_ref().map_or_else(|| fixed.public.clone(), |s| s.vars.clone()),
                icon: fixed.icon.clone(),
                banner: fixed.banner.clone(),
                chat_commands: core.chat_commands.clone(),
                chat_fallback: core.chat && scripts.as_ref().is_some_and(|s| s.command_fallback),
                files: core.files.clone(),
                stream: core.stream.clone(),
                password: fixed.password.clone(),
                handlers: scripts.as_ref().map(|s| s.handlers.clone()).unwrap_or_default(),
            }
        });
        let (incoming, canceled) = (http.take_incoming(), http.take_canceled());
        for r in incoming {
            let token = r.token;
            if scripts.as_ref().is_none_or(|s| s.to.send(ToScripts::Http(r)).is_err()) {
                http.reply(vec![Reply::Fail { token, status: 404 }]);
            }
        }
        if let Some(s) = &scripts {
            canceled.into_iter().for_each(|token| drop(s.to.send(ToScripts::HttpCanceled(token))));
        }
        match replies.recv_timeout(POLL) {
            Ok(r) => http.reply(r),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
        }
    })?;
    Ok(())
}
