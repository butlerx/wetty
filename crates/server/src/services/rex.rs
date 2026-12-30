//! Account-isolated Rex workspaces. Untrusted shell users never share the service UID.
#[path = "rex/accounts.rs"]
mod accounts;
#[path = "rex/ownership.rs"]
mod ownership;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rex::api::{block, server, session, terminal, types};
use rex::data::{TerminalChunk, TerminalStream};
use rex::layout::Layout;
use rex::{BlockRef, Client, Endpoint};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::backend::RexConfig;
use crate::services::backends::{BackendError, RemoteInput, RemoteIo, Spawned};
use accounts::Account;
use ownership::Ownership;

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_CHUNK: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RexError {
    #[error("This workspace is unavailable. Refresh the session list or select another session.")]
    NotFound,
    #[error(
        "The workspace request is invalid. Refresh your session selection and check its labels and split ratio."
    )]
    Invalid,
    #[error(
        "The workspace action could not complete. A native client may control the pane; release it and refresh before retrying."
    )]
    Conflict,
    #[error(
        "Cannot connect to or verify Rex. Ask the administrator to check the per-user socket mapping, Rex server, and server logs."
    )]
    Connection,
    #[error(
        "Workspace ownership storage is unavailable. Ask the administrator to check its permissions and the server logs."
    )]
    Storage,
}

impl From<rex::Error> for RexError {
    fn from(error: rex::Error) -> Self {
        // Never propagate SDK messages: they may name native sessions or contain metadata.
        match error {
            rex::Error::Api { error, .. } => match error.status {
                404 => Self::NotFound,
                400 | 413 | 422 => Self::Invalid,
                403 | 409 => Self::Conflict,
                _ => Self::Connection,
            },
            _ => Self::Connection,
        }
    }
}

/// Detailed startup diagnostics for operators only. Runtime requests use [`RexError`].
#[derive(Debug, thiserror::Error)]
pub enum RexSetupError {
    #[error(
        "Rex requires server.rex.userSockets: map each OS username to its own local Rex socket. A single server.rex.socket cannot isolate untrusted users."
    )]
    MissingUserSockets,
    #[error(
        "Cannot resolve Rex socket {path:?} for {account}: {source}. Start that account's Rex server and check server.rex.userSockets."
    )]
    SocketResolve {
        account: String,
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "Cannot inspect Rex socket {path:?} for {account}: {source}. Start that account's Rex server and verify the socket path."
    )]
    SocketInspect {
        account: String,
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "Cannot inspect Rex socket directory {path:?} for {account}: {source}. Check that the directory exists and WeTTY can traverse it."
    )]
    SocketDirectoryInspect {
        account: String,
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("Rex socket {path:?} for {account} must have an absolute parent directory")]
    InvalidSocketPath {
        account: String,
        path: std::path::PathBuf,
    },
    #[error(
        "Rex endpoint {path:?} for {account} is not a Unix socket. Configure the socket of that account's running Rex server."
    )]
    NotUnixSocket {
        account: String,
        path: std::path::PathBuf,
    },
    #[error(
        "Rex socket {path:?} for {account} is assigned more than once. Give each mapped account a distinct Rex server socket."
    )]
    DuplicateSocket {
        account: String,
        path: std::path::PathBuf,
    },
    #[error(
        "Unsafe Rex socket directory {path:?} for {account} (UID {uid}, mode {mode:o}). Use real directories owned by root, WeTTY, or the mapped account; remove group/world write access (root-owned sticky directories are allowed)."
    )]
    UnsafeDirectory {
        account: String,
        path: std::path::PathBuf,
        uid: u32,
        mode: u32,
    },
    #[error(
        "Rex socket {path:?} belongs to UID {actual_uid}, but {account} has UID {expected_uid}. Configure a server running as the mapped account."
    )]
    SocketUidMismatch {
        account: String,
        path: std::path::PathBuf,
        actual_uid: u32,
        expected_uid: u32,
    },
    #[error(
        "Rex socket {path:?} for {account} is group/world-writable (mode {mode:o}). Restrict it to the mapped account (normally mode 0600)."
    )]
    SocketPermissions {
        account: String,
        path: std::path::PathBuf,
        mode: u32,
    },
    #[error(
        "Invalid Rex account name {account:?}. Use a canonical OS username of at most 64 characters, containing only letters, digits, underscores, or hyphens."
    )]
    InvalidUsername { account: String },
    #[error(
        "Rex account {account} does not exist on this host. Create it or correct server.rex.userSockets."
    )]
    MissingAccount { account: String },
    #[error(
        "Rex account {account} is not canonical. Use the OS account's canonical username {canonical:?}."
    )]
    Alias {
        account: String,
        canonical: std::ffi::OsString,
    },
    #[error(
        "Rex cannot run user workspaces as root ({account}). Map a separate non-root OS account."
    )]
    Root { account: String },
    #[error(
        "Rex account {account} uses WeTTY's service UID {uid}. Run WeTTY and user workspaces under separate accounts so shells cannot access the ownership store."
    )]
    ServiceUid { account: String, uid: u32 },
    #[error(
        "Rex UID {uid} for {account} is mapped more than once. Each user must have a distinct OS execution account."
    )]
    DuplicateUid { account: String, uid: u32 },
    #[error("The local Rex backend requires Unix sockets; this platform is unsupported")]
    UnsupportedPlatform,
    #[error(
        "Rex ownership file {path:?} must be an absolute filename beneath a service-private directory. Set server.rex.ownershipFile."
    )]
    InvalidOwnershipPath {
        path: std::path::PathBuf,
        #[source]
        source: RexError,
    },
    #[error(
        "Cannot initialize Rex ownership storage {path:?} for {account}. Use a WeTTY-owned directory with mode 0700 and files with mode 0600; check for unsafe ancestors, malformed or mismatched records, and another WeTTY process holding the lock."
    )]
    OwnershipInitialization {
        account: String,
        path: std::path::PathBuf,
        #[source]
        source: RexError,
    },
    #[error("Rex initialization worker failed. Check the server logs before retrying: {source}")]
    InitializationJoin {
        #[source]
        source: tokio::task::JoinError,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Horizontal,
    Vertical,
}

impl From<Direction> for types::Direction {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Horizontal => Self::Horizontal,
            Direction::Vertical => Self::Vertical,
        }
    }
}

/// Deliberately closed vocabulary: no raw method names, layouts, options or claims.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceAction {
    NewWindow {
        label: Option<String>,
    },
    SetLabel {
        label: String,
    },
    SetWindowLabel {
        window_id: String,
        label: String,
    },
    CloseWindow {
        window_id: String,
    },
    NewSplit {
        block_id: String,
        direction: Direction,
    },
    CloseBlock {
        block_id: String,
    },
    FocusBlock {
        block_id: String,
    },
    FocusWindow {
        window_id: String,
    },
    MoveWindow {
        window_id: String,
        before_window_id: Option<String>,
    },
    ResizePane {
        before_block_id: String,
        after_block_id: String,
        direction: Direction,
        ratio: f64,
    },
}

impl WorkspaceAction {
    /// Checks the closed workspace action vocabulary.
    ///
    /// # Errors
    /// Returns [`RexError::Invalid`] for invalid identifiers, labels, or split ratios.
    pub fn validate(&self) -> Result<(), RexError> {
        match self {
            Self::NewWindow { label } => validate_label(label.as_deref()),
            Self::SetLabel { label } => validate_label(Some(label)),
            Self::SetWindowLabel { window_id, label } => {
                validate_id(window_id)?;
                validate_label(Some(label))
            }
            Self::CloseWindow { window_id } | Self::FocusWindow { window_id } => {
                validate_id(window_id)
            }
            Self::NewSplit { block_id, .. }
            | Self::CloseBlock { block_id }
            | Self::FocusBlock { block_id } => validate_id(block_id),
            Self::MoveWindow {
                window_id,
                before_window_id,
            } => {
                validate_id(window_id)?;
                if let Some(before) = before_window_id {
                    validate_id(before)?;
                    if before == window_id {
                        return Err(RexError::Invalid);
                    }
                }
                Ok(())
            }
            Self::ResizePane {
                before_block_id,
                after_block_id,
                ratio,
                ..
            } => {
                validate_id(before_block_id)?;
                validate_id(after_block_id)?;
                if before_block_id == after_block_id
                    || !ratio.is_finite()
                    || *ratio <= 0.0
                    || *ratio >= 1.0
                {
                    return Err(RexError::Invalid);
                }
                Ok(())
            }
        }
    }

    fn require_resources(&self, view: &Value) -> Result<(), RexError> {
        match self {
            Self::SetWindowLabel { window_id, .. }
            | Self::CloseWindow { window_id }
            | Self::FocusWindow { window_id } => {
                find_window(view, window_id)?;
            }
            Self::NewSplit { block_id, .. }
            | Self::CloseBlock { block_id }
            | Self::FocusBlock { block_id } => {
                find_block(view, block_id)?;
            }
            Self::MoveWindow {
                window_id,
                before_window_id,
            } => {
                find_window(view, window_id)?;
                if let Some(before) = before_window_id {
                    find_window(view, before)?;
                }
            }
            Self::ResizePane {
                before_block_id,
                after_block_id,
                ..
            } => {
                find_block(view, before_block_id)?;
                find_block(view, after_block_id)?;
                // Two blocks in different windows/layers cannot bound a pane.
                if !same_layer(view, before_block_id, after_block_id) {
                    return Err(RexError::Invalid);
                }
            }
            Self::NewWindow { .. } | Self::SetLabel { .. } => {}
        }
        Ok(())
    }
}

/// Routes only authenticated, operator-mapped OS usernames to isolated accounts.
#[derive(Clone)]
pub struct RexService {
    accounts: Arc<BTreeMap<String, SingleAccountService>>,
}

#[derive(Clone)]
struct SingleAccountService {
    inner: Arc<Inner>,
}

struct Inner {
    account: Account,
    // This mutex covers the complete read/check/RPC/update/fsync transaction.
    ownership: Mutex<Ownership>,
    client: Mutex<Option<Client>>,
}

impl std::fmt::Debug for RexService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RexService").finish_non_exhaustive()
    }
}

impl RexService {
    /// Validates all OS accounts/sockets and loads service-private per-account stores.
    /// No Rex requests at startup; a shared socket is never a fallback.
    ///
    /// # Errors
    /// Returns [`BackendError`] when any account, socket, or ownership directory is unsafe.
    pub async fn new(config: RexConfig) -> Result<Self, BackendError> {
        let accounts = tokio::task::spawn_blocking(move || {
            let selected = accounts::configured(&config.user_sockets)?;
            let mut accounts = BTreeMap::new();
            for account in selected {
                let path = account
                    .ownership_path(&config.ownership_file)
                    .map_err(|source| RexSetupError::InvalidOwnershipPath {
                        path: config.ownership_file.clone(),
                        source,
                    })?;
                let name = account.name.clone();
                let child = SingleAccountService::load(account, &path).map_err(|source| {
                    RexSetupError::OwnershipInitialization {
                        account: name,
                        path: path.clone(),
                        source,
                    }
                })?;
                accounts.insert(child.inner.account.name.clone(), child);
            }
            Ok::<_, BackendError>(accounts)
        })
        .await
        .map_err(|source| RexSetupError::InitializationJoin { source })??;
        Ok(Self {
            accounts: Arc::new(accounts),
        })
    }

    fn account(&self, owner: &str) -> Result<&SingleAccountService, RexError> {
        self.accounts.get(owner).ok_or(RexError::NotFound)
    }

    /// Lists only this mapped account's assigned sessions.
    ///
    /// # Errors
    /// Returns [`RexError`] for an unmapped owner or a failed account operation.
    pub async fn list(&self, owner: &str) -> Result<Value, RexError> {
        self.account(owner)?.list(owner).await
    }

    /// Creates a session in the authenticated user's own Rex server.
    ///
    /// # Errors
    /// Returns [`RexError`] for an unmapped owner or a failed account operation.
    pub async fn create(&self, owner: &str, label: Option<String>) -> Result<Value, RexError> {
        self.account(owner)?.create(owner, label).await
    }

    /// Reads an assigned workspace in this account only.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn view(&self, owner: &str, id: &str) -> Result<Value, RexError> {
        self.account(owner)?.view(owner, id).await
    }

    /// Applies a closed-vocabulary action to this account's workspace.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn action(
        &self,
        owner: &str,
        id: &str,
        action: WorkspaceAction,
    ) -> Result<Value, RexError> {
        self.account(owner)?.action(owner, id, action).await
    }

    /// Destroys an assigned workspace in this account only.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn destroy(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.account(owner)?.destroy(owner, id).await
    }

    /// Opens only a terminal on the mapped account's verified local Rex host.
    ///
    /// # Errors
    /// Returns [`BackendError`] for absent ownership or a failed account operation.
    pub async fn terminal(
        &self,
        owner: &str,
        session_id: &str,
        block_id: &str,
    ) -> Result<Spawned, BackendError> {
        self.account(owner)?
            .terminal(owner, session_id, block_id)
            .await
    }
}

impl SingleAccountService {
    // Production calls this only after accounts::configured validates the OS setup.
    // Unit fixtures inject an Account for MockServer but use the same RPC identity checks.
    fn load(account: Account, path: &std::path::Path) -> Result<Self, RexError> {
        let ownership = Ownership::load(path, account.socket.clone())?;
        if ownership
            .assignments
            .sessions
            .values()
            .any(|owner| owner != &account.name)
        {
            return Err(RexError::Storage);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                account,
                ownership: Mutex::new(ownership),
                client: Mutex::new(None),
            }),
        })
    }

    fn require_account(&self, owner: &str) -> Result<(), RexError> {
        if owner == self.inner.account.name {
            Ok(())
        } else {
            Err(RexError::NotFound)
        }
    }

    /// Only called after local ownership checks (or authenticated ID-less list/create).
    async fn client(&self, owner: &str, store: &mut Ownership) -> Result<Client, RexError> {
        self.require_account(owner)?;
        store.healthy()?;
        let mut cached = self.inner.client.lock().await;
        if let Some(client) = cached.as_ref().filter(|client| !client.is_closed()) {
            return Ok(client.clone());
        }
        self.inner.account.check_socket()?;
        // Reconnect returns a NEW Client; validate it before caching or any session RPC.
        let client = if let Some(old) = cached.as_ref() {
            timed(old.reconnect()).await?
        } else {
            timed(
                Client::builder()
                    .name("WeTTY")
                    .kind("app")
                    .endpoint(Endpoint::Unix(self.inner.account.socket.clone()))
                    .connect(),
            )
            .await?
        };
        let verified = async {
            self.inner.account.check_socket()?;
            let identity = timed(client.call(server::Whoami {})).await?;
            if identity.account.as_deref() != Some(owner) {
                return Err(RexError::Connection);
            }
            let status = timed(client.call(server::Status {})).await?;
            store.bind(status.host_id.filter(|id| !id.is_empty()))
        }
        .await;
        if let Err(error) = verified {
            client.close().await;
            return Err(error);
        }
        *cached = Some(client.clone());
        Ok(client)
    }

    /// Lists only this user's assigned sessions.
    ///
    /// # Errors
    /// Returns [`RexError`] if private storage or the Rex connection cannot be used.
    pub async fn list(&self, owner: &str) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        let listed = timed(client.call(session::List {})).await?;
        let sessions: Vec<_> = listed
            .sessions
            .into_iter()
            .filter(|session| store.require(owner, &session.session_id).is_ok())
            .collect();
        let active = store
            .assignments
            .active
            .get(owner)
            .filter(|id| sessions.iter().any(|session| session.session_id == **id))
            .cloned()
            .or_else(|| sessions.first().map(|session| session.session_id.clone()));
        if let Some(id) = &active {
            store.select(owner, id)?;
        }
        Ok(json!({ "sessions": sessions, "active_session_id": active }))
    }

    /// Creates and durably assigns a session before publishing it.
    ///
    /// # Errors
    /// Returns [`RexError`] if validation, storage, or a Rex request fails.
    pub async fn create(&self, owner: &str, label: Option<String>) -> Result<Value, RexError> {
        self.require_account(owner)?;
        validate_label(label.as_deref())?;
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        // No automatic mutation retries. Ambiguous failures leave an unassigned, hidden session.
        let created = timed(client.call(session::Create {
            label,
            initial_windows: vec![session::create::InitialWindow {
                window_label: None,
                layout: Layout::shell(),
            }],
            idempotency_key: None,
        }))
        .await?;
        // An unexpected reused ID is not a newly-created resource we may destroy.
        if store.assignments.sessions.contains_key(&created.session_id) {
            return Err(RexError::Connection);
        }
        if let Err(error) = store.assign(owner, &created.session_id) {
            // This freshly-created ID is authorized by the creation transaction itself.
            // Do not publish it unless private ownership is durably recorded.
            if timed(client.call(session::Attach {
                session_id: created.session_id.clone(),
            }))
            .await
            .is_ok()
            {
                let _ = timed(client.call(session::Destroy {
                    session_id: created.session_id,
                    undoable: Some(false),
                }))
                .await;
            }
            return Err(error);
        }
        store.require(owner, &created.session_id)?;
        timed(client.call(session::Attach {
            session_id: created.session_id.clone(),
        }))
        .await?;
        read_view(&client, &created.session_id, &store).await
    }

    /// Reads an owned session's authoritative layout.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership is absent, storage fails, or Rex cannot return the view.
    pub async fn view(&self, owner: &str, id: &str) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?; // Before even connecting or attaching.
        let client = self.client(owner, &mut store).await?;
        timed(client.call(session::Attach {
            session_id: id.to_owned(),
        }))
        .await?;
        let view = read_view(&client, id, &store).await?;
        store.select(owner, id)?;
        Ok(view)
    }

    /// Applies a validated action to an owned session.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership, resource validation, storage, or the Rex action fails.
    #[allow(
        clippy::too_many_lines,
        reason = "Keep the closed action vocabulary beside the single ownership/resource gate."
    )]
    pub async fn action(
        &self,
        owner: &str,
        id: &str,
        action: WorkspaceAction,
    ) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        action.validate()?;
        let client = self.client(owner, &mut store).await?;
        timed(client.call(session::Attach {
            session_id: id.to_owned(),
        }))
        .await?;
        let view = read_view(&client, id, &store).await?;
        action.require_resources(&view)?;
        let session_id = id.to_owned();
        match action {
            WorkspaceAction::NewWindow { label } => {
                timed(client.call(session::NewWindow {
                    session_id,
                    window_label: label,
                    layout: Layout::shell(),
                    focus: Some(true),
                    idempotency_key: None,
                }))
                .await?;
            }
            WorkspaceAction::SetLabel { label } => {
                timed(client.call(session::SetLabel {
                    session_id,
                    label: Some(label),
                }))
                .await?;
            }
            WorkspaceAction::SetWindowLabel { window_id, label } => {
                timed(client.call(session::SetWindowLabel {
                    session_id,
                    window_id: Some(window_id),
                    label: Some(label),
                }))
                .await?;
            }
            WorkspaceAction::CloseWindow { window_id } => {
                timed(client.call(session::CloseWindow {
                    session_id,
                    window_id: Some(window_id),
                    undoable: Some(false),
                }))
                .await?;
            }
            WorkspaceAction::NewSplit {
                block_id,
                direction,
            } => {
                timed(client.call(session::NewSplit {
                    session_id,
                    anchor_id: Some(block_id),
                    window_id: None,
                    direction: direction.into(),
                    side: types::Side::After,
                    ratio: Some(0.5),
                    layout: Layout::shell(),
                    focus: Some(true),
                    idempotency_key: None,
                }))
                .await?;
            }
            WorkspaceAction::CloseBlock { block_id } => {
                timed(client.call(block::Close {
                    session_id,
                    block_id: Some(block_id),
                    undoable: Some(false),
                    ..Default::default()
                }))
                .await?;
            }
            WorkspaceAction::FocusBlock { block_id } => {
                timed(client.call(session::FocusBlock {
                    session_id,
                    block_id: Some(block_id),
                }))
                .await?;
            }
            WorkspaceAction::FocusWindow { window_id } => {
                timed(client.call(session::FocusWindow {
                    session_id,
                    window_id: Some(window_id),
                }))
                .await?;
            }
            WorkspaceAction::MoveWindow {
                window_id,
                before_window_id,
            } => {
                timed(client.call(session::MoveWindow {
                    session_id,
                    window_id: Some(window_id),
                    before_window_id,
                }))
                .await?;
            }
            WorkspaceAction::ResizePane {
                before_block_id,
                after_block_id,
                direction,
                ratio,
            } => {
                timed(client.call(session::ResizePane {
                    session_id,
                    before_block_id: Some(before_block_id),
                    after_block_id: Some(after_block_id),
                    direction: direction.into(),
                    ratio,
                }))
                .await?;
            }
        }
        let view = read_view(&client, id, &store).await?;
        store.select(owner, id)?;
        Ok(view)
    }

    /// Explicitly destroys an owned session.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership is absent or Rex/storage cannot complete the operation.
    pub async fn destroy(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        let client = self.client(owner, &mut store).await?;
        timed(client.call(session::Attach {
            session_id: id.to_owned(),
        }))
        .await?;
        timed(client.call(session::Destroy {
            session_id: id.to_owned(),
            undoable: Some(false),
        }))
        .await?;
        store.remove(owner, id)
    }

    /// Attaches to an owned terminal without stealing a native client's control.
    ///
    /// # Errors
    /// Returns [`BackendError`] if ownership, native control, or terminal stream setup fails.
    pub async fn terminal(
        &self,
        owner: &str,
        session_id: &str,
        block_id: &str,
    ) -> Result<Spawned, BackendError> {
        self.open_terminal(owner, session_id, block_id)
            .await
            .map_err(Into::into)
    }

    async fn open_terminal(
        &self,
        owner: &str,
        id: &str,
        block_id: &str,
    ) -> Result<Spawned, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        validate_id(block_id)?;
        let client = self.client(owner, &mut store).await?;
        let attached = timed(client.call(session::Attach {
            session_id: id.to_owned(),
        }))
        .await?;
        let view = read_view(&client, id, &store).await?;
        let target = find_block(&view, block_id)?;
        if target["creator_name"].as_str() != Some("com.superlogical.terminal") {
            return Err(RexError::Invalid);
        }
        require_native_owner(target, &attached.client_id)?;
        let claimed = timed(client.call(session::OwnBlock {
            session_id: id.to_owned(),
            block_ids: vec![Some(block_id.to_owned())],
            mode: Some("request".into()),
        }))
        .await?;
        if !claimed.blocks.iter().any(|block| {
            block.block_id.as_deref() == Some(block_id)
                && block.owner.as_deref() == Some(&attached.client_id)
        }) {
            return Err(RexError::Conflict);
        }
        // All local checks precede data.connect, which TerminalStream::open issues.
        store.require(owner, id)?;
        let block = BlockRef::new(id, block_id);
        let stream = timed(TerminalStream::open(&client, &block)).await?;
        let (spawned, io) = RemoteIo::new();
        tokio::spawn(run_terminal(
            self.clone(),
            owner.to_owned(),
            client,
            attached.client_id,
            block,
            stream,
            io,
        ));
        Ok(spawned)
    }

    async fn input(
        &self,
        owner: &str,
        client: &Client,
        client_id: &str,
        block: &BlockRef,
        input: RemoteInput,
    ) -> Result<(), RexError> {
        self.require_account(owner)?;
        let store = self.inner.ownership.lock().await;
        store.require(owner, &block.session_id)?;
        let view = read_view(client, &block.session_id, &store).await?;
        require_native_owner(find_block(&view, &block.block_id)?, client_id)?;
        match input {
            RemoteInput::Bytes(bytes) => {
                // The RPC accepts text, not arbitrary bytes. Reject invalid UTF-8 explicitly,
                // never lossy-convert keystrokes or send them on the data websocket.
                let data = String::from_utf8(bytes).map_err(|_| RexError::Invalid)?;
                let expected = i64::try_from(data.len()).map_err(|_| RexError::Invalid)?;
                let written = timed(client.call_block(block, terminal::Write { data })).await?;
                if written.bytes_written != expected {
                    return Err(RexError::Connection);
                }
            }
            RemoteInput::Resize(size) => {
                if size.cols == 0 || size.rows == 0 {
                    return Err(RexError::Invalid);
                }
                timed(client.call_block(
                    block,
                    terminal::Resize {
                        columns: u64::from(size.cols),
                        rows: u64::from(size.rows),
                        cell_width_px: None,
                        cell_height_px: None,
                    },
                ))
                .await?;
            }
        }
        Ok(())
    }
}

async fn timed<T>(
    future: impl std::future::Future<Output = Result<T, rex::Error>>,
) -> Result<T, RexError> {
    tokio::time::timeout(RPC_TIMEOUT, future)
        .await
        .map_err(|_| RexError::Connection)?
        .map_err(Into::into)
}

async fn read_view(client: &Client, id: &str, store: &Ownership) -> Result<Value, RexError> {
    // This is a fixed SDK method, not user-controlled RPC passthrough. Retain unknown
    // fields, block flavors and layer kinds instead of reserializing lossy SDK types.
    let view = timed(client.call_raw("session.view", json!({ "session_id": id })))
        .await?
        .payload;
    if !view.is_object() || view["session_id"].as_str() != Some(id) {
        return Err(RexError::Connection);
    }
    let host = store
        .assignments
        .server_id
        .as_deref()
        .ok_or(RexError::Storage)?;
    // Native Rex clients may place remote-account blocks into an owned session.
    // Never expose or operate those blocks via this account's control connection.
    if layers(&view)
        .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
        .any(|block| block["host_id"].as_str() != Some(host))
    {
        return Err(RexError::Conflict);
    }
    Ok(view)
}

fn validate_id(id: &str) -> Result<(), RexError> {
    if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
        Err(RexError::Invalid)
    } else {
        Ok(())
    }
}

/// Checks labels before forwarding them to Rex.
///
/// # Errors
/// Returns [`RexError::Invalid`] for overlong labels or control characters.
pub fn validate_label(label: Option<&str>) -> Result<(), RexError> {
    if label.is_some_and(|label| label.chars().count() > 128 || label.chars().any(char::is_control))
    {
        Err(RexError::Invalid)
    } else {
        Ok(())
    }
}

fn find_window<'a>(view: &'a Value, id: &str) -> Result<&'a Value, RexError> {
    view["windows"]
        .as_array()
        .and_then(|windows| {
            windows
                .iter()
                .find(|window| window["window_id"].as_str() == Some(id))
        })
        .ok_or(RexError::NotFound)
}

fn layers(view: &Value) -> impl Iterator<Item = &Value> {
    view["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|window| window["layers"].as_array().into_iter().flatten())
}

fn find_block<'a>(view: &'a Value, id: &str) -> Result<&'a Value, RexError> {
    layers(view)
        .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
        .find(|block| block["block_id"].as_str() == Some(id))
        .ok_or(RexError::NotFound)
}

fn same_layer(view: &Value, before: &str, after: &str) -> bool {
    layers(view).any(|layer| {
        let blocks = layer["blocks"].as_array();
        blocks.is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block["block_id"].as_str() == Some(before))
                && blocks
                    .iter()
                    .any(|block| block["block_id"].as_str() == Some(after))
        })
    })
}

fn require_native_owner(block: &Value, client_id: &str) -> Result<(), RexError> {
    match &block["owner"] {
        Value::Null => Ok(()),
        Value::String(owner) if owner == client_id => Ok(()),
        _ => Err(RexError::Conflict),
    }
}

/// Small streaming decoder: at most three incomplete UTF-8 bytes are carried.
#[derive(Default)]
struct Decoder {
    carry: Vec<u8>,
}
impl Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.carry.extend_from_slice(bytes);
        let mut consumed = self.carry.len();
        if let Err(error) = std::str::from_utf8(&self.carry) {
            // Find a trailing incomplete character even if an earlier byte was invalid.
            let mut offset = error.valid_up_to();
            loop {
                match std::str::from_utf8(&self.carry[offset..]) {
                    Ok(_) => break,
                    Err(error) => {
                        offset += error.valid_up_to();
                        if let Some(length) = error.error_len() {
                            offset += length;
                        } else {
                            consumed = offset;
                            break;
                        }
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&self.carry[..consumed]).into_owned();
        self.carry.drain(..consumed);
        text
    }
    fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.carry)).into_owned()
    }
}

/// Detect Rex's Ghostty snapshot before exposing any native bytes to xterm.
#[derive(Default)]
enum SnapshotMode {
    #[default]
    Detect,
    Prefix(Vec<u8>),
    Ansi,
    Ghostty,
}

impl SnapshotMode {
    fn output(&mut self, next: bytes::Bytes) -> Option<bytes::Bytes> {
        const MAGIC: &[u8] = b"GHOSTSNP";
        match self {
            Self::Ghostty => None,
            Self::Ansi => Some(next),
            Self::Detect | Self::Prefix(_) => {
                let mut prefix = match std::mem::take(self) {
                    Self::Prefix(prefix) => prefix,
                    _ => Vec::new(),
                };
                if prefix.is_empty() && next.len() >= MAGIC.len() {
                    if next.starts_with(MAGIC) {
                        *self = Self::Ghostty;
                        None
                    } else {
                        *self = Self::Ansi;
                        Some(next)
                    }
                } else {
                    prefix.extend_from_slice(&next);
                    if prefix.len() >= MAGIC.len() && prefix.starts_with(MAGIC) {
                        *self = Self::Ghostty;
                        None
                    } else if prefix.len() < MAGIC.len() && MAGIC.starts_with(&prefix) {
                        *self = Self::Prefix(prefix);
                        None
                    } else {
                        *self = Self::Ansi;
                        Some(bytes::Bytes::from(prefix))
                    }
                }
            }
        }
    }
}

impl SingleAccountService {
    async fn vt_snapshot(
        &self,
        owner: &str,
        client: &Client,
        block: &BlockRef,
    ) -> Result<String, RexError> {
        self.require_account(owner)?;
        let store = self.inner.ownership.lock().await;
        store.require(owner, &block.session_id)?;
        read_view(client, &block.session_id, &store).await?;
        let snapshot = timed(client.call_block(
            block,
            terminal::Format {
                format: Some("vt".into()),
                extra_charsets: Some(true),
                extra_cursor: Some(true),
                extra_modes: Some(true),
                extra_keyboard: Some(true),
                extra_palette: Some(true),
                extra_scrolling_region: Some(true),
                extra_style: Some(true),
                extra_tabstops: Some(true),
                ..Default::default()
            },
        ))
        .await?;
        if snapshot.id.is_some() || snapshot.content.len() > 1024 * 1024 {
            return Err(RexError::Invalid);
        }
        Ok(format!("\u{1b}c{}", snapshot.content))
    }
}

async fn run_terminal(
    service: SingleAccountService,
    owner: String,
    client: Client,
    client_id: String,
    block: BlockRef,
    mut stream: TerminalStream,
    mut io: RemoteIo,
) {
    let output_tx = io.output.clone();
    let mut decoder = Decoder::default();
    let mut bytes = bytes::Bytes::new();
    let mut output: Option<String> = None;
    let mut exited = None;
    let mut ended = false;
    let mut mode = SnapshotMode::default();
    let mut dirty = false;
    let mut render_at = None;
    loop {
        if output.is_none() && !bytes.is_empty() {
            let next = bytes.split_to(bytes.len().min(OUTPUT_CHUNK));
            let text = decoder.decode(&next);
            if !text.is_empty() {
                output = Some(text);
            }
            if output.is_none() {
                continue;
            }
        }
        if output.is_none() && bytes.is_empty() && !dirty {
            if let Some(code) = exited.take() {
                io.finish(code);
            }
            if ended {
                break;
            }
        }
        let paused = *io.paused.borrow();
        let render = async {
            match render_at {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = &mut io.stop => break,
            changed = io.paused.changed() => { if changed.is_err() { break; } }
            permit = output_tx.reserve(), if output.is_some() && !paused => {
                let Ok(permit) = permit else { break; };
                if let Some(text) = output.take() { permit.send(text); }
            }
            () = render, if dirty && output.is_none() && bytes.is_empty() && !paused => {
                tokio::select! {
                    _ = &mut io.stop => break,
                    snapshot = service.vt_snapshot(&owner, &client, &block) => {
                        match snapshot {
                            Ok(frame) => bytes = bytes::Bytes::from(frame),
                            Err(_) if ended => {},
                            Err(_) => { io.finish(1); break; }
                        }
                    }
                }
                dirty = false;
                render_at = None;
            }
            input = io.input.recv() => {
                let Some(input) = input else { break; };
                tokio::select! {
                    _ = &mut io.stop => break,
                    result = service.input(&owner, &client, &client_id, &block, input) => {
                        if result.is_err() { io.finish(1); break; }
                    }
                }
            }
            chunk = stream.next(), if output.is_none() && bytes.is_empty() && !paused && !ended => {
                match chunk {
                    Ok(Some(TerminalChunk::Output(next))) => {
                        if let Some(next) = mode.output(next) { bytes = next; }
                        else if matches!(mode, SnapshotMode::Ghostty) {
                            dirty = true;
                            render_at.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_millis(20));
                        }
                    }
                    Ok(Some(TerminalChunk::Resize(size))) => {
                        // Rex metadata is not terminal output. Browser dimensions arrive via
                        // RemoteInput::Resize; never forward APC ownership metadata as text.
                        tracing::trace!(cols = size.cols, rows = size.rows, "Rex terminal resized");
                        if matches!(mode, SnapshotMode::Ghostty) { dirty = true; render_at = Some(tokio::time::Instant::now()); }
                    }
                    Ok(Some(TerminalChunk::ChildExited { exit_code })) => {
                        let text = decoder.finish();
                        if !text.is_empty() { output = Some(text); }
                        exited = Some(u32::try_from(exit_code).unwrap_or(1));
                        if matches!(mode, SnapshotMode::Ghostty) { dirty = true; render_at = Some(tokio::time::Instant::now()); }
                        // This is NOT EOF: Rex leaves the stream open until detach.
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        let text = decoder.finish();
                        if !text.is_empty() { output = Some(text); }
                        ended = true;
                        if io.exit.is_some() { exited = Some(1); }
                    }
                    Err(_) => { io.finish(1); break; }
                }
            }
        }
    }
    // Dropping TerminalStream closes only its data connection. The shared control
    // connection stays attached for workspace polling; no block/session destruction.
    drop(stream);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rex::testing::MockServer;

    async fn fixture() -> (MockServer, SingleAccountService) {
        fixture_for("alice").await
    }

    async fn fixture_for(owner: &str) -> (MockServer, SingleAccountService) {
        use std::os::unix::fs::PermissionsExt;
        let mock = MockServer::start().await;
        let Endpoint::Unix(socket) = mock.endpoint() else {
            panic!("Unix mock");
        };
        std::fs::set_permissions(
            socket.parent().expect("mock directory"),
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("private mock directory");
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("socket mode");
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some(owner.into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        let status = types::ServerStatus {
            host_id: Some("stable-host".into()),
            ..Default::default()
        };
        mock.reply(
            "server.status",
            serde_json::to_value(status).expect("status"),
        );
        mock.reply(
            "session.attach",
            json!({"client_id":"client:wetty","view":{"revision":1}}),
        );
        // Only the OS account configuration is injected; Whoami/host validation
        // and all ownership/connection logic remain the production implementation.
        let account = Account {
            name: owner.into(),
            uid: users::get_effective_uid(),
            socket,
        };
        let path = account
            .ownership_path(
                &account
                    .socket
                    .parent()
                    .expect("parent")
                    .join("private/owners.json"),
            )
            .expect("store path");
        let service = SingleAccountService::load(account, &path).expect("service");
        (mock, service)
    }

    fn shell_view(id: &str, native_owner: Option<&str>) -> Value {
        json!({"session_id":id,"revision":1,"future":{"preserved":true},"windows":[{"window_id":"window:one","layers":[{"kind":"tiled","blocks":[{"block_id":"block:one","creator_name":"com.superlogical.terminal","host_id":"stable-host","owner":native_owner}]}]}]})
    }

    async fn assign(service: &SingleAccountService, owner: &str, id: &str) {
        service
            .inner
            .ownership
            .lock()
            .await
            .assign(owner, id)
            .expect("assignment");
    }

    #[tokio::test]
    async fn public_constructor_has_no_shared_or_current_service_account_escape_hatch() {
        let mock = MockServer::start().await;
        let Endpoint::Unix(socket) = mock.endpoint() else {
            panic!("Unix mock");
        };
        let base = socket.parent().expect("parent").join("private/owners.json");
        let mut config = RexConfig {
            socket: socket.clone(),
            ownership_file: base,
            user_sockets: BTreeMap::new(),
        };
        assert!(RexService::new(config.clone()).await.is_err());
        let current = users::get_user_by_uid(users::get_effective_uid()).expect("service account");
        config
            .user_sockets
            .insert(current.name().to_string_lossy().into_owned(), socket);
        assert!(RexService::new(config).await.is_err());
        assert!(mock.requests().is_empty());
        assert!(mock.hellos().is_empty());
    }

    #[tokio::test]
    async fn whoami_mismatch_blocks_all_session_and_data_operations_without_caching() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("bob".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
        assert_eq!(
            service.create("alice", None).await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service.view("alice", "session:alice").await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::NewWindow { label: None }
                )
                .await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service.destroy("alice", "session:alice").await,
            Err(RexError::Connection)
        );
        assert!(
            service
                .terminal("alice", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert!(service.inner.client.lock().await.is_none());
        assert!(
            mock.requests()
                .iter()
                .all(|request| request.method == "server.whoami")
        );
        assert!(
            service
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .server_id
                .is_none()
        );
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output::default()).expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
    }

    #[tokio::test]
    async fn reconnect_rechecks_account_and_stable_host_before_any_session_rpc() {
        let (mock, service) = fixture().await;
        mock.reply("session.list", json!({"sessions":[]}));
        service.list("alice").await.expect("first connection");
        let old = service.inner.client.lock().await.clone().expect("client");
        mock.drop_controls();
        tokio::time::timeout(Duration::from_secs(2), old.closed())
            .await
            .expect("closed");
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("bob".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("alice".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        mock.reply(
            "server.status",
            serde_json::to_value(types::ServerStatus {
                host_id: Some("different-account-host".into()),
                ..Default::default()
            })
            .expect("status"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Storage));
        assert_eq!(
            mock.requests()
                .iter()
                .filter(|r| r.method == "session.list")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn remote_or_missing_block_hosts_cannot_receive_mutations_or_data_tickets() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        for host in [json!("another-account-host"), Value::Null] {
            let mut view = shell_view("session:alice", None);
            view["windows"][0]["layers"][0]["blocks"][0]["host_id"] = host;
            mock.reply("session.view", view);
            assert_eq!(
                service.view("alice", "session:alice").await,
                Err(RexError::Conflict)
            );
            assert_eq!(
                service
                    .action(
                        "alice",
                        "session:alice",
                        WorkspaceAction::CloseBlock {
                            block_id: "block:one".into()
                        }
                    )
                    .await,
                Err(RexError::Conflict)
            );
            assert!(
                service
                    .terminal("alice", "session:alice", "block:one")
                    .await
                    .is_err()
            );
        }
        assert!(mock.requests().iter().all(|request| {
            !["block.close", "session.own_block", "data.connect"].contains(&request.method.as_str())
        }));
    }

    #[tokio::test]
    async fn forged_owner_is_denied_before_any_rex_call_or_connection() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        assert_eq!(
            service.view("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert_eq!(
            service
                .action(
                    "bob",
                    "session:alice",
                    WorkspaceAction::SetLabel {
                        label: "stolen".into()
                    }
                )
                .await,
            Err(RexError::NotFound)
        );
        assert_eq!(
            service.destroy("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert!(
            service
                .terminal("bob", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert_eq!(
            service.view("alice", "native-unassigned").await,
            Err(RexError::NotFound)
        );
        assert!(mock.requests().is_empty());
        assert!(mock.hellos().is_empty());
    }

    #[tokio::test]
    async fn lists_hide_unassigned_sessions_and_clients_and_selection_are_user_isolated() {
        let (alice_mock, alice_child) = fixture().await;
        let (bob_mock, bob_child) = fixture_for("bob").await;
        assign(&alice_child, "alice", "session:alice").await;
        assign(&bob_child, "bob", "session:bob").await;
        let service = RexService {
            accounts: Arc::new(BTreeMap::from([
                ("alice".into(), alice_child.clone()),
                ("bob".into(), bob_child.clone()),
            ])),
        };
        alice_mock.reply("session.list", json!({"sessions":[{"session_id":"session:alice","label":"work"},{"session_id":"native","label":"alice"},{"session_id":"session:bob","label":"private"}]}));
        bob_mock.reply(
            "session.list",
            json!({"sessions":[{"session_id":"session:bob","label":"Bob"}]}),
        );
        let alice = service.list("alice").await.expect("list");
        let bob = service.list("bob").await.expect("list");
        assert_eq!(alice["sessions"].as_array().expect("sessions").len(), 1);
        assert_eq!(alice["active_session_id"], "session:alice");
        assert_eq!(bob["active_session_id"], "session:bob");
        service.list("alice").await.expect("cached client");
        assert_eq!(alice_mock.hellos().len(), 1);
        assert_eq!(bob_mock.hellos().len(), 1);
        assert_ne!(
            alice_child.inner.account.socket,
            bob_child.inner.account.socket
        );
        assert_ne!(
            alice_child
                .inner
                .account
                .ownership_path(std::path::Path::new("/private/owners.json"))
                .expect("alice store"),
            bob_child
                .inner
                .account
                .ownership_path(std::path::Path::new("/private/owners.json"))
                .expect("bob store")
        );
        for mock in [&alice_mock, &bob_mock] {
            assert!(
                mock.requests()
                    .iter()
                    .all(|request| request.method != "session.attach"
                        && request.method != "data.connect")
            );
        }
        let before = bob_mock.requests().len();
        assert_eq!(
            service.view("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert_eq!(service.list("unmapped").await, Err(RexError::NotFound));
        assert_eq!(bob_mock.requests().len(), before);
        assert_eq!(
            bob_child
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .sessions
                .len(),
            1
        );
        assert_eq!(
            alice_child
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .sessions
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn owned_views_preserve_unknown_objects_and_forged_blocks_never_get_tickets_or_mutations()
    {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        let raw = shell_view("session:alice", None);
        mock.reply("session.view", raw.clone());
        assert_eq!(
            service.view("alice", "session:alice").await.expect("view"),
            raw
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::CloseBlock {
                        block_id: "forged".into()
                    }
                )
                .await,
            Err(RexError::NotFound)
        );
        assert!(
            service
                .terminal("alice", "session:alice", "forged")
                .await
                .is_err()
        );
        mock.reply("session.view", shell_view("session:alice", Some("native")));
        assert!(
            service
                .terminal("alice", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert!(mock.requests().iter().all(|request| {
            !["block.close", "session.own_block", "data.connect"].contains(&request.method.as_str())
        }));
    }

    #[tokio::test]
    async fn failed_ownership_save_destroys_only_the_unpublished_new_session() {
        use std::os::unix::fs::symlink;
        let (mock, service) = fixture().await;
        let account = &service.inner.account;
        let path = account
            .ownership_path(
                &account
                    .socket
                    .parent()
                    .expect("parent")
                    .join("private/owners.json"),
            )
            .expect("store path");
        mock.on("session.create", move |_| {
            std::fs::remove_file(&path).expect("remove ownership");
            symlink("missing", &path).expect("unsafe ownership");
            Ok(json!({"session_id":"session:new"}))
        });
        mock.reply("session.destroy", json!({}));
        assert_eq!(service.create("alice", None).await, Err(RexError::Storage));
        let requests = mock.requests();
        let destroyed = requests
            .iter()
            .find(|request| request.method == "session.destroy")
            .expect("rollback");
        assert_eq!(destroyed.payload["session_id"], "session:new");
        assert_eq!(
            service.view("alice", "session:new").await,
            Err(RexError::Storage)
        );
        assert_eq!(mock.requests().len(), requests.len());
    }

    #[tokio::test]
    async fn simultaneous_creation_assignments_survive_restart() {
        let (alice_mock, alice_child) = fixture().await;
        let (bob_mock, bob_child) = fixture_for("bob").await;
        for mock in [&alice_mock, &bob_mock] {
            // Equal native IDs from different servers are still separate workspaces.
            mock.reply("session.create", json!({"session_id":"session:one"}));
            mock.reply("session.view", shell_view("session:one", None));
        }
        let accounts = [
            alice_child.inner.account.clone(),
            bob_child.inner.account.clone(),
        ];
        let service = RexService {
            accounts: Arc::new(BTreeMap::from([
                ("alice".into(), alice_child),
                ("bob".into(), bob_child),
            ])),
        };
        let (alice, bob) = tokio::join!(
            service.create("alice", Some("same-label".into())),
            service.create("bob", Some("same-label".into()))
        );
        assert_eq!(alice.expect("alice")["session_id"], "session:one");
        assert_eq!(bob.expect("bob")["session_id"], "session:one");
        drop(service);
        for account in accounts {
            let base = account
                .socket
                .parent()
                .expect("parent")
                .join("private/owners.json");
            let path = account.ownership_path(&base).expect("path");
            let restored = SingleAccountService::load(account.clone(), &path).expect("restore");
            let store = restored.inner.ownership.lock().await;
            store
                .require(&account.name, "session:one")
                .expect("durable assignment");
            assert_eq!(store.assignments.active[&account.name], "session:one");
            assert_eq!(store.assignments.sessions.len(), 1);
            assert!(
                store
                    .require(
                        if account.name == "alice" {
                            "bob"
                        } else {
                            "alice"
                        },
                        "session:one"
                    )
                    .is_err()
            );
        }
    }

    #[test]
    fn ghostty_magic_is_detected_across_chunks_without_emitting_binary_snapshot_bytes() {
        let mut mode = SnapshotMode::default();
        assert!(mode.output(bytes::Bytes::from_static(b"GHO")).is_none());
        assert!(
            mode.output(bytes::Bytes::from_static(b"STSNP\0binary snapshot"))
                .is_none()
        );
        assert!(matches!(mode, SnapshotMode::Ghostty));
        assert!(
            mode.output(bytes::Bytes::from_static(
                b"live output is a change notification"
            ))
            .is_none()
        );
        let mut ansi = SnapshotMode::default();
        assert_eq!(
            ansi.output(bytes::Bytes::from_static(b"screen")),
            Some(bytes::Bytes::from_static(b"screen"))
        );
        assert!(matches!(ansi, SnapshotMode::Ansi));
    }

    #[tokio::test]
    async fn ghostty_streams_use_authoritative_vt_redraws_and_preserve_final_output() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let mut formatted = terminal::format::Output {
            content: "VT-ready".into(),
            ..Default::default()
        };
        mock.reply(
            "com.superlogical.terminal.format",
            serde_json::to_value(&formatted).expect("format"),
        );
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"GHO");
        stream.push(b"STSNP\0not ANSI");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        let first = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("redraw")
            .expect("output");
        assert_eq!(first, "\u{1b}cVT-ready");
        formatted.content = "VT-finished".into();
        mock.reply(
            "com.superlogical.terminal.format",
            serde_json::to_value(&formatted).expect("format"),
        );
        stream.push(b"unrenderable binary delta");
        stream.push_rex_message(json!({"type":"child_exited","exit_code":0}));
        let final_frame = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("redraw")
            .expect("output");
        assert_eq!(final_frame, "\u{1b}cVT-finished");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit")
                .expect("status"),
            0
        );
        assert!(
            mock.requests()
                .iter()
                .filter(|request| request.method == "com.superlogical.terminal.format")
                .all(|request| request.payload["args"]["format"] == "vt")
        );
        drop(spawned.terminal);
    }

    #[tokio::test]
    async fn terminal_uses_rpc_input_request_ownership_and_child_exit_is_not_eof() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let resized = Arc::new(tokio::sync::Notify::new());
        let resized_handler = Arc::clone(&resized);
        mock.on("com.superlogical.terminal.write", |request| {
            Ok(json!({"bytes_written":request["args"]["data"].as_str().expect("text").len()}))
        });
        mock.on("com.superlogical.terminal.resize", move |_| {
            resized_handler.notify_one();
            Ok(json!({}))
        });
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"snapshot \xe2\x82");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        assert_eq!(spawned.output.recv().await.expect("snapshot"), "snapshot ");
        stream.push(b"\xac");
        assert_eq!(spawned.output.recv().await.expect("unicode"), "€");
        spawned
            .terminal
            .write(b"echo hi\n".to_vec())
            .expect("input");
        spawned.terminal.resize(crate::models::Dimensions {
            cols: 100,
            rows: 40,
        });
        // FIFO input processing is observed via its RPC, without polling/sleeping.
        tokio::time::timeout(Duration::from_secs(2), resized.notified())
            .await
            .expect("input RPCs completed");
        stream.push_rex_message(json!({"type":"resize","cols":100,"rows":40}));
        stream.push_rex_message(json!({"type":"child_exited","exit_code":7}));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit timeout")
                .expect("exit"),
            7
        );
        assert!(!spawned.output.is_closed());
        let requests = mock.requests();
        assert!(
            requests
                .iter()
                .any(|r| r.method == "session.own_block" && r.payload["mode"] == "request")
        );
        assert!(
            requests
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.write"
                    && r.payload["args"]["data"] == "echo hi\n")
        );
        assert!(
            requests
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.resize"
                    && r.payload["args"]["columns"] == 100)
        );
        assert!(stream.received_from_client().is_empty());
        drop(spawned.terminal);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
                .await
                .expect("detach")
                .is_none()
        );
        assert!(
            mock.requests()
                .iter()
                .all(|r| r.method != "session.destroy" && r.method != "block.close")
        );
    }

    #[tokio::test]
    async fn huge_snapshots_are_bounded_and_drop_stops_while_output_is_blocked_or_paused() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(vec![b'x'; 2 * 1024 * 1024]);
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        let first = spawned.output.recv().await.expect("snapshot piece");
        assert!(first.len() <= OUTPUT_CHUNK);
        spawned.terminal.pause();
        drop(spawned.terminal);
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(text) = spawned.output.recv().await {
                assert!(text.len() <= OUTPUT_CHUNK);
            }
        })
        .await
        .expect("stopped despite bounded output");
        assert!(
            mock.requests()
                .iter()
                .all(|r| r.method != "session.destroy" && r.method != "block.close")
        );
    }

    #[tokio::test]
    async fn reads_replace_closed_cached_clients_but_mutations_are_never_retried() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply("session.list", json!({"sessions":[]}));
        service.list("alice").await.expect("first client");
        let old = service.inner.client.lock().await.clone().expect("client");
        mock.drop_controls();
        tokio::time::timeout(Duration::from_secs(2), old.closed())
            .await
            .expect("closed");
        service.list("alice").await.expect("replacement client");
        assert!(old.is_closed());
        assert!(
            !service
                .inner
                .client
                .lock()
                .await
                .as_ref()
                .expect("client")
                .is_closed()
        );
        mock.reply("session.view", shell_view("session:alice", None));
        mock.fail(
            "session.new_window",
            rex::ErrorCode::Timeout,
            503,
            "sensitive native metadata",
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::NewWindow { label: None }
                )
                .await,
            Err(RexError::Connection)
        );
        assert_eq!(
            mock.requests()
                .iter()
                .filter(|r| r.method == "session.new_window")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn input_rejects_non_utf8_and_invalid_resize_without_block_rpc() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        let client = {
            let mut store = service.inner.ownership.lock().await;
            service.client("alice", &mut store).await.expect("client")
        };
        let block = BlockRef::new("session:alice", "block:one");
        assert_eq!(
            service
                .input(
                    "alice",
                    &client,
                    "client:wetty",
                    &block,
                    RemoteInput::Bytes(vec![0xff])
                )
                .await,
            Err(RexError::Invalid)
        );
        assert_eq!(
            service
                .input(
                    "alice",
                    &client,
                    "client:wetty",
                    &block,
                    RemoteInput::Resize(crate::models::Dimensions { cols: 0, rows: 24 })
                )
                .await,
            Err(RexError::Invalid)
        );
        assert!(
            mock.requests()
                .iter()
                .all(|r| !r.method.starts_with("com.superlogical.terminal."))
        );
    }

    #[test]
    fn actions_reject_arbitrary_rpc_and_invalid_values() {
        assert!(
            serde_json::from_value::<WorkspaceAction>(json!({"type":"own_block","block_id":"b"}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<WorkspaceAction>(json!({"type":"new_window","layout":{}}))
                .is_err()
        );
        assert!(validate_label(Some(&"x".repeat(129))).is_err());
        assert!(validate_label(Some("secret\nlabel")).is_err());
        let action = WorkspaceAction::ResizePane {
            before_block_id: "b".into(),
            after_block_id: "c".into(),
            direction: Direction::Horizontal,
            ratio: f64::NAN,
        };
        assert!(action.validate().is_err());
    }

    #[test]
    fn resources_must_be_in_the_owned_view_and_native_owners_are_not_stolen() {
        let view = json!({"windows":[{"window_id":"w","layers":[{"kind":"future","blocks":[{"block_id":"b","owner":"native"}]}]}]});
        assert!(find_block(&view, "forged").is_err());
        assert!(
            WorkspaceAction::FocusWindow {
                window_id: "other-session-window".into()
            }
            .require_resources(&view)
            .is_err()
        );
        assert!(require_native_owner(find_block(&view, "b").expect("block"), "wetty").is_err());
        assert_eq!(view["windows"][0]["layers"][0]["kind"], "future");
    }

    #[test]
    fn utf8_output_spans_snapshots_and_stream_chunks() {
        let mut decoder = Decoder::default();
        let mut output = String::new();
        for byte in "é€😀".as_bytes() {
            output.push_str(&decoder.decode(&[*byte]));
        }
        assert_eq!(output, "é€😀");
        assert_eq!(decoder.decode(b"a\xffb\xe2\x82"), "a\u{fffd}b");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }
}
