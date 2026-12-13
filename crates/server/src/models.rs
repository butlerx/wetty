//! Domain types shared by the routes and the services.

pub mod origin;
pub mod protocol;
pub mod session_end;

pub use origin::{Origin, OriginError};
pub use protocol::{ClientEvent, Commit, Dimensions, ServerControl};
pub use session_end::SessionEnd;
