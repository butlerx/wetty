//! Account-isolated Rex workspaces. Untrusted shell users never share the service UID.

mod accounts;
mod ownership;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use rex::api::events::{ServerEvent, SessionEvent};
use rex::api::{block, server, session, terminal, types};
use rex::data::{TerminalChunk, TerminalStream};
use rex::layout::Layout;
use rex::{BlockRef, Client, Endpoint, Event, Events};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::backend::RexConfig;
use crate::error::describe;
use crate::services::backends::{BackendError, RemoteInput, RemoteIo, Spawned};
use crate::services::terminals::Utf8Decoder;
use accounts::Account;
use ownership::Ownership;
pub use ownership::StorageError;

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_CHUNK: usize = 8192;
/// How long a redraw waits after one failed for a reason that may pass.
const REDRAW_RETRY: Duration = Duration::from_secs(1);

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
        "This pane is already open in another browser tab or window. Close it there, then reconnect."
    )]
    PaneOpen,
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

/// Why an account's Rex server can't be used. For the log only.
#[derive(Debug, thiserror::Error)]
enum ConnectError {
    #[error("it didn't answer within {} seconds", RPC_TIMEOUT.as_secs())]
    Timeout,
    #[error(transparent)]
    Rex(#[from] rex::Error),
    #[error("it runs as {0:?}: check server.rex.userSockets")]
    OtherAccount(Option<String>),
}

impl ConnectError {
    /// Logs the details, and gives the browser what it may see.
    fn report(self, account: &str) -> RexError {
        tracing::warn!(
            account,
            error = describe(&self),
            "couldn't connect to the account's Rex server"
        );
        match self {
            Self::Rex(error) => error.into(),
            Self::Timeout | Self::OtherAccount(_) => RexError::Connection,
        }
    }
}

/// Waits for one step of connecting to `account`'s Rex server.
async fn connecting<T>(
    account: &str,
    step: impl Future<Output = Result<T, rex::Error>>,
) -> Result<T, RexError> {
    tokio::time::timeout(RPC_TIMEOUT, step)
        .await
        .map_err(|_| ConnectError::Timeout)
        .and_then(|result| result.map_err(ConnectError::from))
        .map_err(|error| error.report(account))
}

/// Detailed startup diagnostics for operators only. Runtime requests use [`RexError`].
#[derive(Debug, thiserror::Error)]
pub enum RexSetupError {
    #[error(
        "Rex requires server.rex.userSockets: map each OS username to its own local Rex server socket."
    )]
    MissingUserSockets,
    #[error(
        "Cannot resolve Rex socket {path:?} for {account}: {source}. Start that account's Rex server and check server.rex.userSockets."
    )]
    SocketResolve {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "Cannot inspect Rex socket {path:?} for {account}: {source}. Start that account's Rex server and verify the socket path."
    )]
    SocketInspect {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "Cannot inspect Rex socket directory {path:?} for {account}: {source}. Check that the directory exists and WeTTY can traverse it."
    )]
    SocketDirectoryInspect {
        account: String,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Rex socket {path:?} for {account} must have an absolute parent directory")]
    InvalidSocketPath { account: String, path: PathBuf },
    #[error(
        "Rex endpoint {path:?} for {account} is not a Unix socket. Configure the socket of that account's running Rex server."
    )]
    NotUnixSocket { account: String, path: PathBuf },
    #[error(
        "Rex socket {path:?} for {account} is assigned more than once. Give each mapped account a distinct Rex server socket."
    )]
    DuplicateSocket { account: String, path: PathBuf },
    #[error(
        "Unsafe Rex socket directory {path:?} for {account} (UID {uid}, mode {mode:o}). Use real directories owned by root, WeTTY, or the mapped account; remove group/world write access (root-owned sticky directories are allowed)."
    )]
    UnsafeDirectory {
        account: String,
        path: PathBuf,
        uid: u32,
        mode: u32,
    },
    #[error(
        "Rex socket {path:?} belongs to UID {actual_uid}, but {account} has UID {expected_uid}. Configure a server running as the mapped account."
    )]
    SocketUidMismatch {
        account: String,
        path: PathBuf,
        actual_uid: u32,
        expected_uid: u32,
    },
    #[error(
        "Rex socket {path:?} for {account} is group/world-writable (mode {mode:o}). Restrict it to the mapped account (normally mode 0600)."
    )]
    SocketPermissions {
        account: String,
        path: PathBuf,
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
        canonical: OsString,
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
        path: PathBuf,
        #[source]
        source: StorageError,
    },
    #[error("Cannot use the Rex ownership file for {account}: {source}")]
    OwnershipInitialization {
        account: String,
        #[source]
        source: StorageError,
    },
    #[error("Rex setup stopped unexpectedly: {source}")]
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
    open_panes: OpenPanes,
}

/// The panes browsers have open, by block ID. All of an account's browser tabs
/// share one Rex client, which may hold a single connection to each pane.
#[derive(Clone, Debug, Default)]
struct OpenPanes(Arc<StdMutex<BTreeSet<String>>>);

impl OpenPanes {
    /// Claims a pane until the returned guard is dropped.
    fn claim(&self, block_id: &str) -> Result<OpenPane, RexError> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.insert(block_id.to_owned())
            .then(|| OpenPane {
                panes: self.clone(),
                block_id: block_id.to_owned(),
            })
            .ok_or(RexError::PaneOpen)
    }
}

/// Keeps a pane claimed while a browser has it open.
#[derive(Debug)]
struct OpenPane {
    panes: OpenPanes,
    block_id: String,
}

impl Drop for OpenPane {
    fn drop(&mut self) {
        let mut open = self.panes.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.remove(&self.block_id);
    }
}

impl fmt::Debug for RexService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
            accounts::configured(&config.user_sockets)?
                .into_iter()
                .map(|account| {
                    let path =
                        account
                            .ownership_path(&config.ownership_file)
                            .map_err(|source| RexSetupError::InvalidOwnershipPath {
                                path: config.ownership_file.clone(),
                                source,
                            })?;
                    let name = account.name.clone();
                    match SingleAccountService::load(account, &path) {
                        Ok(service) => Ok((name, service)),
                        Err(source) => Err(RexSetupError::OwnershipInitialization {
                            account: name,
                            source,
                        }),
                    }
                })
                .collect::<Result<BTreeMap<_, _>, _>>()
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
    fn load(account: Account, path: &Path) -> Result<Self, StorageError> {
        let ownership = Ownership::load(path, account.socket.clone())?;
        if ownership
            .assignments
            .sessions
            .values()
            .any(|owner| owner != &account.name)
        {
            return Err(StorageError::OtherAccount {
                path: path.to_owned(),
                account: account.name,
            });
        }
        Ok(Self {
            inner: Arc::new(Inner {
                account,
                ownership: Mutex::new(ownership),
                client: Mutex::new(None),
                open_panes: OpenPanes::default(),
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
            connecting(owner, old.reconnect()).await?
        } else {
            connecting(
                owner,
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
            let identity = connecting(owner, client.call(server::Whoami {})).await?;
            if identity.account.as_deref() != Some(owner) {
                return Err(ConnectError::OtherAccount(identity.account).report(owner));
            }
            let status = connecting(owner, client.call(server::Status {})).await?;
            store.bind(status.host_id.filter(|id| !id.is_empty()))?;
            Ok(())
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
            return Err(error.into());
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
    /// Returns [`RexError`] if ownership is absent or Rex cannot complete the operation.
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
        // The session is gone, so this succeeded even if the record of who
        // owned it can't be removed. The storage failure itself is logged too.
        if store.remove(owner, id).is_err() {
            tracing::warn!(
                session = id,
                "destroyed a Rex session but couldn't remove its ownership record"
            );
        }
        Ok(())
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
        // Before the first view, so no later change to it is missed.
        let events = client.events();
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
        let open = self.inner.open_panes.claim(block_id)?;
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
        let host = store.server_id()?.to_owned();
        let (spawned, io) = RemoteIo::new();
        let pane = Pane {
            client,
            client_id: attached.client_id,
            host,
            block,
            access: Access::Stale,
            _open: open,
        };
        tokio::spawn(run_terminal(pane, events, stream, io));
        Ok(spawned)
    }
}

/// What the last session view said about a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// The session may have changed since; read its view again before relying on it.
    Stale,
    /// On this account's host, but controlled by another client.
    Viewer,
    /// On this account's host, and free for this client to type into.
    Owner,
}

/// One open terminal pane. [`SingleAccountService::open_terminal`] has already
/// checked that its session belongs to the signed-in user.
struct Pane {
    client: Client,
    client_id: String,
    /// The account's own Rex host.
    host: String,
    block: BlockRef,
    access: Access,
    _open: OpenPane,
}

impl Pane {
    /// Reads the session's view again, only if it may have changed. Needs no
    /// ownership lock: a session leaves its user only by being destroyed, and
    /// then it has no view.
    async fn refresh(&mut self) -> Result<Access, RexError> {
        if self.access == Access::Stale {
            let view = read_host_view(&self.client, &self.block.session_id, &self.host).await?;
            let block = find_block(&view, &self.block.block_id)?;
            self.access = match require_native_owner(block, &self.client_id) {
                Ok(()) => Access::Owner,
                Err(_) => Access::Viewer,
            };
        }
        Ok(self.access)
    }

    /// Notes that `event` may have changed what [`Self::refresh`] checked.
    fn observe(&mut self, event: &Result<Event, rex::Error>) {
        let unrelated = matches!(
            event,
            Ok(Event { event: ServerEvent::Session(envelope), .. })
                if envelope.session_id != self.block.session_id
                    || matches!(envelope.event, SessionEvent::BlockEvent(_))
        );
        if !unrelated {
            self.access = Access::Stale;
        }
    }

    /// Whether `error` means the pane is gone, rather than one request refused.
    fn is_lost(&self, error: RexError) -> bool {
        error == RexError::NotFound || self.client.is_closed()
    }

    async fn input(&mut self, input: RemoteInput) -> Result<(), RexError> {
        if self.refresh().await? != Access::Owner {
            return Err(RexError::Conflict);
        }
        match input {
            RemoteInput::Bytes(bytes) => {
                // The RPC accepts text, not arbitrary bytes. Reject invalid UTF-8 explicitly,
                // never lossy-convert keystrokes or send them on the data websocket.
                let data = String::from_utf8(bytes).map_err(|_| RexError::Invalid)?;
                let expected = i64::try_from(data.len()).map_err(|_| RexError::Invalid)?;
                let written = timed(
                    self.client
                        .call_block(&self.block, terminal::Write { data }),
                )
                .await?;
                if written.bytes_written != expected {
                    return Err(RexError::Connection);
                }
            }
            RemoteInput::Resize(size) => {
                timed(self.client.call_block(
                    &self.block,
                    terminal::Resize {
                        // A hidden pane can measure as nothing; Rex needs at least one cell.
                        columns: u64::from(size.cols.max(1)),
                        rows: u64::from(size.rows.max(1)),
                        cell_width_px: None,
                        cell_height_px: None,
                    },
                ))
                .await?;
            }
        }
        Ok(())
    }

    async fn vt_snapshot(&mut self) -> Result<String, RexError> {
        self.refresh().await?;
        let snapshot = timed(self.client.call_block(
            &self.block,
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

async fn timed<T>(future: impl Future<Output = Result<T, rex::Error>>) -> Result<T, RexError> {
    tokio::time::timeout(RPC_TIMEOUT, future)
        .await
        .map_err(|_| RexError::Connection)?
        .map_err(Into::into)
}

async fn read_view(client: &Client, id: &str, store: &Ownership) -> Result<Value, RexError> {
    read_host_view(client, id, store.server_id()?).await
}

async fn read_host_view(client: &Client, id: &str, host: &str) -> Result<Value, RexError> {
    // This is a fixed SDK method, not user-controlled RPC passthrough. Retain unknown
    // fields, block flavors and layer kinds instead of reserializing lossy SDK types.
    let view = timed(client.call_raw("session.view", json!({ "session_id": id })))
        .await?
        .payload;
    if !view.is_object() || view["session_id"].as_str() != Some(id) {
        return Err(RexError::Connection);
    }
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
    fn output(&mut self, next: Bytes) -> Option<Bytes> {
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
                        Some(Bytes::from(prefix))
                    }
                }
            }
        }
    }
}

/// Shows `error` in the terminal, after any `output` still waiting.
fn report_input(output: &mut Option<String>, error: RexError) {
    let notice = format!("\r\n[WeTTY: input may not have been delivered. {error}]\r\n");
    output.get_or_insert_default().push_str(&notice);
}

#[allow(
    clippy::too_many_lines,
    reason = "One select loop owns the pane's state; splitting it would hide the order of its arms."
)]
async fn run_terminal(
    mut pane: Pane,
    mut events: Events,
    mut stream: TerminalStream,
    mut io: RemoteIo,
) {
    let output_tx = io.output.clone();
    let mut decoder = Utf8Decoder::default();
    let mut bytes = Bytes::new();
    let mut output: Option<String> = None;
    let mut exited = None;
    let mut ended = false;
    let mut mode = SnapshotMode::default();
    let mut dirty = false;
    let mut render_at = None;
    let mut connected = true;
    // The last input failure shown, so a held key doesn't fill the screen with it.
    let mut reported = None;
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
            event = events.recv(), if connected => {
                connected = !matches!(event, Err(rex::Error::ConnectionLost(_)));
                pane.observe(&event);
            }
            permit = output_tx.reserve(), if output.is_some() && !paused => {
                let Ok(permit) = permit else { break; };
                if let Some(text) = output.take() { permit.send(text); }
            }
            () = render, if dirty && output.is_none() && bytes.is_empty() && !paused => {
                let snapshot = tokio::select! {
                    _ = &mut io.stop => break,
                    snapshot = pane.vt_snapshot() => snapshot,
                };
                dirty = false;
                render_at = None;
                match snapshot {
                    Ok(frame) => bytes = Bytes::from(frame),
                    // The program is over: report that rather than wait for a last redraw.
                    Err(_) if ended || exited.is_some() => {}
                    // An incomplete redraw would show the wrong screen; it fails explicitly.
                    Err(error) if error == RexError::Invalid || pane.is_lost(error) => {
                        io.finish(1);
                        break;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "Rex redraw failed; trying again");
                        dirty = true;
                        render_at = Some(tokio::time::Instant::now() + REDRAW_RETRY);
                    }
                }
            }
            input = io.input.recv() => {
                let Some(input) = input else { break; };
                let typed = matches!(input, RemoteInput::Bytes(_));
                let result = tokio::select! {
                    _ = &mut io.stop => break,
                    result = pane.input(input) => result,
                };
                match result {
                    Ok(()) => reported = None,
                    Err(error) if pane.is_lost(error) => { io.finish(1); break; }
                    // Never sent again: a request that timed out may still have arrived.
                    Err(error) => {
                        tracing::debug!(%error, typed, "Rex terminal request failed");
                        if typed && reported.replace(error) != Some(error) {
                            report_input(&mut output, error);
                        }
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
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use rex::testing::MockServer;

    use super::*;
    use crate::models::Dimensions;

    async fn fixture() -> (MockServer, SingleAccountService) {
        fixture_for("alice").await
    }

    async fn fixture_for(owner: &str) -> (MockServer, SingleAccountService) {
        let mock = MockServer::start().await;
        let Endpoint::Unix(socket) = mock.endpoint() else {
            panic!("Unix mock");
        };
        std::fs::set_permissions(
            socket.parent().expect("mock directory"),
            Permissions::from_mode(0o700),
        )
        .expect("private mock directory");
        std::fs::set_permissions(&socket, Permissions::from_mode(0o600)).expect("socket mode");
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

    #[test]
    fn a_pane_is_open_in_one_browser_tab_at_a_time() {
        let panes = OpenPanes::default();
        let first = panes.claim("block:one").expect("free");
        assert_eq!(
            panes.claim("block:one").expect_err("taken"),
            RexError::PaneOpen
        );
        assert!(panes.claim("block:two").is_ok());
        drop(first);
        assert!(panes.claim("block:one").is_ok());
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
                .ownership_path(Path::new("/private/owners.json"))
                .expect("alice store"),
            bob_child
                .inner
                .account
                .ownership_path(Path::new("/private/owners.json"))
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
    async fn destroying_a_session_succeeds_even_if_its_record_cannot_be_removed() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:old").await;
        let account = &service.inner.account;
        let folder = account.socket.parent().expect("parent");
        let path = account
            .ownership_path(&folder.join("private/owners.json"))
            .expect("store path");
        mock.on("session.destroy", move |_| {
            std::fs::remove_file(&path).expect("remove ownership");
            symlink("missing", &path).expect("unsafe ownership");
            Ok(json!({}))
        });
        assert_eq!(service.destroy("alice", "session:old").await, Ok(()));
        // The store no longer authorizes anything.
        assert_eq!(
            service.view("alice", "session:old").await,
            Err(RexError::Storage)
        );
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
        assert!(mode.output(Bytes::from_static(b"GHO")).is_none());
        assert!(
            mode.output(Bytes::from_static(b"STSNP\0binary snapshot"))
                .is_none()
        );
        assert!(matches!(mode, SnapshotMode::Ghostty));
        assert!(
            mode.output(Bytes::from_static(b"live output is a change notification"))
                .is_none()
        );
        let mut ansi = SnapshotMode::default();
        assert_eq!(
            ansi.output(Bytes::from_static(b"screen")),
            Some(Bytes::from_static(b"screen"))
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
        spawned.terminal.resize(Dimensions {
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

    async fn pane(service: &SingleAccountService) -> Pane {
        let mut store = service.inner.ownership.lock().await;
        Pane {
            client: service.client("alice", &mut store).await.expect("client"),
            client_id: "client:wetty".into(),
            host: store.server_id().expect("bound host").to_owned(),
            block: BlockRef::new("session:alice", "block:one"),
            access: Access::Stale,
            _open: OpenPanes::default().claim("block:one").expect("free"),
        }
    }

    #[tokio::test]
    async fn input_rejects_non_utf8_without_block_rpc_and_clamps_empty_resizes() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply("com.superlogical.terminal.resize", json!({}));
        let mut pane = pane(&service).await;
        assert_eq!(
            pane.input(RemoteInput::Bytes(vec![0xff])).await,
            Err(RexError::Invalid)
        );
        assert!(
            mock.requests()
                .iter()
                .all(|r| !r.method.starts_with("com.superlogical.terminal."))
        );
        assert_eq!(
            pane.input(RemoteInput::Resize(Dimensions { cols: 0, rows: 24 }))
                .await,
            Ok(())
        );
        assert!(
            mock.requests()
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.resize"
                    && r.payload["args"]["columns"] == 1
                    && r.payload["args"]["rows"] == 24)
        );
    }

    fn view_changed(session_id: &str) -> ServerEvent {
        ServerEvent::Session(rex::api::events::SessionEnvelope {
            session_id: session_id.into(),
            event: SessionEvent::SessionViewChanged(rex::api::events::SessionViewChanged {
                revision: 2,
            }),
        })
    }

    fn requests(mock: &MockServer, method: &str) -> usize {
        mock.requests()
            .iter()
            .filter(|request| request.method == method)
            .count()
    }

    #[tokio::test]
    async fn typing_reads_the_view_again_only_after_the_session_changes() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "com.superlogical.terminal.write",
            json!({"bytes_written":1}),
        );
        let mut pane = pane(&service).await;
        // Another pane's workspace change holds this for as long as it takes.
        let _busy = service.inner.ownership.lock().await;
        let mut events = pane.client.events();
        for _ in 0..3 {
            pane.input(RemoteInput::Bytes(b"x".to_vec()))
                .await
                .expect("typed");
        }
        assert_eq!(requests(&mock, "session.view"), 1);
        mock.emit(view_changed("session:other"));
        pane.observe(&events.recv().await);
        assert_eq!(pane.access, Access::Owner);
        mock.emit(view_changed("session:alice"));
        pane.observe(&events.recv().await);
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:native")),
        );
        assert_eq!(
            pane.input(RemoteInput::Bytes(b"x".to_vec())).await,
            Err(RexError::Conflict)
        );
        assert_eq!(requests(&mock, "session.view"), 2);
        assert_eq!(requests(&mock, "com.superlogical.terminal.write"), 3);
    }

    #[tokio::test]
    async fn a_refused_keystroke_keeps_the_pane_and_a_missing_block_ends_it() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        let healthy = shell_view("session:alice", Some("client:wetty"));
        let mut with_remote_block = healthy.clone();
        with_remote_block["windows"][0]["layers"][0]["blocks"]
            .as_array_mut()
            .expect("blocks")
            .push(json!({"block_id":"block:remote","host_id":"other-host"}));
        mock.reply("session.view", healthy.clone());
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        mock.on("com.superlogical.terminal.write", |request| {
            Ok(json!({"bytes_written":request["args"]["data"].as_str().expect("text").len()}))
        });
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"ready");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        assert_eq!(spawned.output.recv().await.expect("output"), "ready");
        let client = service.inner.client.lock().await.clone().expect("client");
        // Both subscribers get an event at once, so the pane has it once this one does.
        let mut events = client.events();

        mock.reply("session.view", with_remote_block);
        mock.emit(view_changed("session:alice"));
        events.recv().await.expect("event");
        spawned.terminal.write(b"a".to_vec()).expect("queued");
        let notice = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("notice")
            .expect("pane is open");
        assert!(notice.contains("input may not have been delivered"));
        assert!(spawned.exit.try_recv().is_err(), "the pane is still open");

        mock.reply("session.view", healthy);
        mock.emit(view_changed("session:alice"));
        events.recv().await.expect("event");
        spawned.terminal.write(b"b".to_vec()).expect("queued");
        tokio::time::timeout(Duration::from_secs(2), async {
            while requests(&mock, "com.superlogical.terminal.write") == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("typing works again");

        mock.fail(
            "com.superlogical.terminal.write",
            rex::ErrorCode::NotFound,
            404,
            "gone",
        );
        spawned.terminal.write(b"c".to_vec()).expect("queued");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit")
                .expect("status"),
            1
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
}
