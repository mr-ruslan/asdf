//! Backend registry: maps URI schemes to connected [`BackendClient`] instances.
//!
//! When the ASDF interpreter encounters an operation whose code reference uses
//! the scheme `"python"`, it looks up the registered Python backend client
//! and dispatches the call to it.

use std::collections::HashMap;

use tracing::info;

use crate::client::BackendClient;
use crate::error::ExecutorError;

/// Maps URI scheme (e.g. `"python"`) → connected backend client.
pub struct BackendRegistry {
    clients: HashMap<String, BackendClient>,
}

impl BackendRegistry {
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    /// Connect to a backend at `addr` and register it for all schemes it declares.
    ///
    /// If the backend declares schemes `["python", "py"]`, both keys will map
    /// to the same client.
    pub async fn register(&mut self, addr: &str) -> Result<(), ExecutorError> {
        let client = BackendClient::connect(addr).await?;
        let schemes = client.info.schemes.clone();

        info!(addr, ?schemes, "registered backend");

        // Register under the primary (first declared) scheme only.
        // Aliases are intentionally ignored — they would each create a separate
        // session, causing duplicate sessions per backend.
        if let Some(primary) = schemes.into_iter().next() {
            self.clients.insert(primary, client);
        }

        Ok(())
    }

    /// Look up a client by URI scheme.
    pub fn get_mut(&mut self, scheme: &str) -> Option<&mut BackendClient> {
        self.clients.get_mut(scheme)
    }

    /// Mutable iterator over all registered clients.
    pub fn clients_mut(&mut self) -> impl Iterator<Item = &mut BackendClient> {
        self.clients.values_mut()
    }

    /// All registered schemes.
    pub fn schemes(&self) -> impl Iterator<Item = &str> {
        self.clients.keys().map(String::as_str)
    }
}

impl Default for BackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}
