//! The client side of the started resources, and what is made from it: their files sealed and hashed, the index HTTP
//! serves them from, and the index of their `stream/` folders. That reads and hashes whole files, up to gigabytes at a
//! resource's first start: the server does it on the scripts' thread and hands the core the result, ready.

use std::sync::Arc;

use crate::stream::{HashCache, Limits, StreamIndex};
use crate::{ClientResource, FileIndex};

#[derive(Clone, Default)]
pub struct Catalog {
    /// In start order.
    pub(crate) res: Vec<ClientResource>,
    /// The key the files are sealed with for the cache and HTTP; None: they go plain.
    pub(crate) key: Option<[u8; 32]>,
    pub(crate) limits: Limits,
    hashes: HashCache,
}

/// What the core and HTTP need after the started resources changed.
pub struct Indexes {
    pub(crate) files: Arc<FileIndex>,
    pub(crate) stream: StreamIndex,
    pub(crate) log: Vec<String>,
}

impl Catalog {
    /// `cr` prepared, in the place of the one of its name or last.
    pub fn start(&mut self, mut cr: ClientResource) -> (ClientResource, Indexes) {
        cr.prepare(self.key.as_ref());
        self.place(cr.clone());
        (cr, self.index())
    }

    /// None: it was not there.
    pub fn stop(&mut self, name: &str) -> Option<Indexes> {
        self.remove(name).then(|| self.index())
    }

    pub(crate) fn set(&mut self, mut res: Vec<ClientResource>) -> Indexes {
        res.iter_mut().for_each(|c| c.prepare(self.key.as_ref()));
        self.res = res;
        self.index()
    }

    pub(crate) fn set_key(&mut self, key: [u8; 32]) {
        self.key = Some(key);
        for c in &mut self.res {
            c.cached.clear();
            c.prepare(Some(&key));
        }
    }

    pub(crate) fn place(&mut self, cr: ClientResource) {
        match self.res.iter_mut().find(|c| c.name == cr.name) {
            Some(c) => *c = cr,
            None => self.res.push(cr),
        }
    }

    pub(crate) fn remove(&mut self, name: &str) -> bool {
        let before = self.res.len();
        self.res.retain(|c| c.name != name);
        self.res.len() != before
    }

    fn index(&mut self) -> Indexes {
        let dirs: Vec<_> = self.res.iter().filter(|c| !c.dir.as_os_str().is_empty()).map(|c| (c.name.clone(), c.dir.clone())).collect();
        let mut log = Vec::new();
        let stream = StreamIndex::build(&dirs, self.limits, &mut self.hashes, &mut log);
        Indexes { files: Arc::new(FileIndex::of(&self.res)), stream, log }
    }
}

/// Where the manager says which resources' client side starts and stops: the core itself, or the scripts' thread, which
/// makes the indexes and passes them on.
pub trait Clients {
    fn start_client_resource(&mut self, cr: ClientResource);
    fn stop_client_resource(&mut self, name: &str);
}

impl Clients for crate::Core {
    fn start_client_resource(&mut self, cr: ClientResource) {
        crate::Core::start_client_resource(self, cr);
    }

    fn stop_client_resource(&mut self, name: &str) {
        crate::Core::stop_client_resource(self, name);
    }
}
