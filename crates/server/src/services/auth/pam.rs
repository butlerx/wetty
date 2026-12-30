//! Password checks through the system's PAM library.
//!
//! `libpam` is loaded at the first sign-in rather than linked: builds need no
//! PAM headers for the platform they target, and the server still starts, with
//! password sign-in refused, where the library isn't installed.
#![expect(
    unsafe_code,
    reason = "PAM is a C library; every call into it is in this module"
)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::LazyLock;

use super::{AuthError, Identity};

// Values from Linux-PAM's <security/_pam_types.h>, which are part of its ABI.
const SUCCESS: c_int = 0;
const BUF_ERR: c_int = 5;
const PERM_DENIED: c_int = 6;
const AUTH_ERR: c_int = 7;
const CRED_INSUFFICIENT: c_int = 8;
const USER_UNKNOWN: c_int = 10;
const MAXTRIES: c_int = 11;
const NEW_AUTHTOK_REQD: c_int = 12;
const ACCT_EXPIRED: c_int = 13;
const CONV_ERR: c_int = 19;
const PROMPT_ECHO_OFF: c_int = 1;
const PROMPT_ECHO_ON: c_int = 2;
const ERROR_MSG: c_int = 3;
const TEXT_INFO: c_int = 4;
const ITEM_USER: c_int = 2;
const DISALLOW_NULL_AUTHTOK: c_int = 1;
/// The most messages one conversation call may carry (`PAM_MAX_NUM_MSG`).
const MAX_MESSAGES: usize = 32;

#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct Response {
    text: *mut c_char,
    /// Unused by PAM; always zero.
    code: c_int,
}

type Converse =
    unsafe extern "C" fn(c_int, *const *const Message, *mut *mut Response, *mut c_void) -> c_int;

#[repr(C)]
struct Conversation {
    converse: Converse,
    data: *mut c_void,
}

/// `pam_handle_t`, which only PAM looks inside.
type Handle = c_void;

/// The functions used, from the one `libpam` this process loads and never unloads.
struct Library {
    start: unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        *const Conversation,
        *mut *mut Handle,
    ) -> c_int,
    authenticate: unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
    acct_mgmt: unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
    get_item: unsafe extern "C" fn(*const Handle, c_int, *mut *const c_void) -> c_int,
    end: unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
}

static LIBRARY: LazyLock<Option<Library>> = LazyLock::new(Library::load);

impl Library {
    fn load() -> Option<Self> {
        // SAFETY: the name is a C string. Loading runs the library's own initialisers.
        let library = unsafe { libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW) };
        if library.is_null() {
            return None;
        }
        let symbol = |name: &CStr| {
            // SAFETY: `library` is a loaded library, and `name` a C string.
            let address = unsafe { libc::dlsym(library, name.as_ptr()) };
            (!address.is_null()).then_some(address)
        };
        // SAFETY: each symbol has the signature its field declares, in every
        // libpam with this soname, and a function pointer is as wide as `void *`.
        unsafe {
            Some(Self {
                start: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(
                        *const c_char,
                        *const c_char,
                        *const Conversation,
                        *mut *mut Handle,
                    ) -> c_int,
                >(symbol(c"pam_start")?),
                authenticate: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
                >(symbol(c"pam_authenticate")?),
                acct_mgmt: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
                >(symbol(c"pam_acct_mgmt")?),
                get_item: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*const Handle, c_int, *mut *const c_void) -> c_int,
                >(symbol(c"pam_get_item")?),
                end: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut Handle, c_int) -> c_int,
                >(symbol(c"pam_end")?),
            })
        }
    }
}

/// What PAM's modules are told when they ask.
struct Credentials {
    username: CString,
    password: CString,
}

/// One PAM transaction, ended on drop.
struct Transaction<'a> {
    library: &'a Library,
    handle: *mut Handle,
    status: c_int,
    /// PAM keeps a pointer to these until the transaction ends.
    _credentials: Box<Credentials>,
}

impl<'a> Transaction<'a> {
    fn start(
        library: &'a Library,
        service: &CStr,
        credentials: Credentials,
    ) -> Result<Self, c_int> {
        let credentials = Box::new(credentials);
        let conversation = Conversation {
            converse,
            data: ptr::from_ref::<Credentials>(&credentials).cast_mut().cast(),
        };
        let mut handle = ptr::null_mut();
        // SAFETY: the strings and `conversation` outlive the call, which copies
        // them. `credentials` is boxed and dropped only after `pam_end`.
        let status = unsafe {
            (library.start)(
                service.as_ptr(),
                credentials.username.as_ptr(),
                &raw const conversation,
                &raw mut handle,
            )
        };
        if status != SUCCESS || handle.is_null() {
            return Err(status);
        }
        Ok(Self {
            library,
            handle,
            status,
            _credentials: credentials,
        })
    }

    fn authenticate(&mut self) -> Result<(), c_int> {
        // SAFETY: `handle` came from `pam_start` and hasn't been ended.
        self.status = unsafe { (self.library.authenticate)(self.handle, DISALLOW_NULL_AUTHTOK) };
        self.check()
    }

    fn check_account(&mut self) -> Result<(), c_int> {
        // SAFETY: as in `authenticate`.
        self.status = unsafe { (self.library.acct_mgmt)(self.handle, 0) };
        self.check()
    }

    /// The account PAM settled on, which a module may have mapped from the name typed.
    fn username(&mut self) -> Result<String, c_int> {
        let mut item = ptr::null();
        // SAFETY: as in `authenticate`; `item` is somewhere to put a pointer.
        self.status = unsafe { (self.library.get_item)(self.handle, ITEM_USER, &raw mut item) };
        self.check()?;
        if item.is_null() {
            return Err(BUF_ERR);
        }
        // SAFETY: PAM_USER is a C string that PAM owns until the transaction ends.
        let username = unsafe { CStr::from_ptr(item.cast()) };
        username.to_str().map(str::to_owned).map_err(|_| BUF_ERR)
    }

    fn check(&self) -> Result<(), c_int> {
        if self.status == SUCCESS {
            Ok(())
        } else {
            Err(self.status)
        }
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // SAFETY: `handle` came from `pam_start`, and this is the only place it ends.
        unsafe { (self.library.end)(self.handle, self.status) };
    }
}

/// Answers PAM's prompts with the [`Credentials`] in `data`.
///
/// # Safety
/// Called by PAM only: `messages` points to `count` messages, `responses` is
/// somewhere to put the answers, and `data` is what [`Transaction::start`] gave.
unsafe extern "C" fn converse(
    count: c_int,
    messages: *const *const Message,
    responses: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    let Ok(count @ 1..=MAX_MESSAGES) = usize::try_from(count) else {
        return CONV_ERR;
    };
    if messages.is_null() || responses.is_null() || data.is_null() {
        return CONV_ERR;
    }
    // SAFETY: `data` is a live `Credentials`, only ever read.
    let credentials = unsafe { &*data.cast::<Credentials>() };
    // PAM frees the answers with free(3), so they come from C's allocator.
    // SAFETY: calloc has no preconditions; its zeroes are valid `Response`s.
    let answers = unsafe { libc::calloc(count, size_of::<Response>()) }.cast::<Response>();
    if answers.is_null() {
        return BUF_ERR;
    }
    let answered = (0..count).try_for_each(|index| {
        // SAFETY: Linux-PAM passes an array of `count` pointers to messages.
        let message = unsafe { (*messages.add(index)).as_ref() }.ok_or(CONV_ERR)?;
        let answer = match message.style {
            PROMPT_ECHO_ON => &credentials.username,
            PROMPT_ECHO_OFF => &credentials.password,
            // Shown to nobody: a module's text could say whether the account exists.
            ERROR_MSG | TEXT_INFO => return Ok(()),
            _ => return Err(CONV_ERR),
        };
        // SAFETY: `answer` is a C string.
        let text = unsafe { libc::strdup(answer.as_ptr()) };
        if text.is_null() {
            return Err(BUF_ERR);
        }
        // SAFETY: `index` is within the `count` responses allocated above.
        unsafe { (*answers.add(index)).text = text };
        Ok(())
    });
    match answered {
        Ok(()) => {
            // SAFETY: checked non-null above. PAM owns the answers from here.
            unsafe { *responses = answers };
            SUCCESS
        }
        Err(status) => {
            // SAFETY: PAM hasn't seen the answers, each is null or from strdup.
            unsafe {
                for index in 0..count {
                    libc::free((*answers.add(index)).text.cast());
                }
                libc::free(answers.cast());
            }
            status
        }
    }
}

/// Checks a password and its account, and returns the account's canonical name.
/// Blocks while PAM's modules work. No PAM session or credential is retained.
pub(super) fn verify(
    service: &str,
    username: &str,
    password: String,
) -> Result<Identity, AuthError> {
    let Some(library) = LIBRARY.as_ref() else {
        tracing::warn!(
            "Cannot load libpam.so.0; install the system's PAM library to use password sign-in"
        );
        return Err(AuthError::Internal);
    };
    let service_name = CString::new(service).map_err(|_| AuthError::Internal)?;
    let credentials = Credentials {
        username: CString::new(username).map_err(|_| AuthError::Unauthorized)?,
        password: CString::new(password).map_err(|_| AuthError::Unauthorized)?,
    };
    let mut transaction =
        Transaction::start(library, &service_name, credentials).map_err(|code| {
            tracing::warn!(
                pam_service = service,
                code,
                "Cannot initialize PAM; verify the configured service policy and system modules"
            );
            AuthError::Internal
        })?;
    transaction.authenticate().map_err(refusal)?;
    transaction.check_account().map_err(refusal)?;
    let username = transaction.username().map_err(|code| {
        tracing::warn!(
            pam_service = service,
            code,
            "PAM did not return a canonical account identity"
        );
        AuthError::Internal
    })?;
    Ok(Identity { username })
}

/// Tells a refused sign-in from PAM itself not working.
fn refusal(code: c_int) -> AuthError {
    match code {
        AUTH_ERR | USER_UNKNOWN | PERM_DENIED | CRED_INSUFFICIENT | MAXTRIES | ACCT_EXPIRED
        | NEW_AUTHTOK_REQD => AuthError::Unauthorized,
        _ => {
            tracing::warn!(
                code,
                "PAM authentication is unavailable; check the policy, modules, and server permissions"
            );
            AuthError::Internal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks `converse` for answers to messages of `styles`, as PAM would.
    fn ask(styles: &[c_int]) -> Result<Vec<Option<String>>, c_int> {
        let credentials = Credentials {
            username: c"alice".to_owned(),
            password: c"test-password".to_owned(),
        };
        let messages: Vec<Message> = styles
            .iter()
            .map(|style| Message {
                style: *style,
                text: c"prompt".as_ptr(),
            })
            .collect();
        let pointers: Vec<*const Message> = messages.iter().map(ptr::from_ref).collect();
        let mut answers: *mut Response = ptr::null_mut();
        let count = c_int::try_from(styles.len()).expect("few messages");
        // SAFETY: every pointer outlives the call, as PAM guarantees.
        let status = unsafe {
            converse(
                count,
                pointers.as_ptr(),
                &raw mut answers,
                ptr::from_ref(&credentials).cast_mut().cast(),
            )
        };
        if status != SUCCESS {
            assert!(answers.is_null(), "nothing is handed over on failure");
            return Err(status);
        }
        // SAFETY: on success there is one answer per message, owned by the caller.
        unsafe {
            let texts = (0..styles.len())
                .map(|index| {
                    let text = (*answers.add(index)).text;
                    let copy = (!text.is_null())
                        .then(|| CStr::from_ptr(text).to_str().expect("UTF-8").to_owned());
                    libc::free(text.cast());
                    copy
                })
                .collect();
            libc::free(answers.cast());
            Ok(texts)
        }
    }

    #[test]
    fn prompts_get_the_credentials_and_messages_get_nothing() {
        assert_eq!(
            ask(&[PROMPT_ECHO_ON, TEXT_INFO, PROMPT_ECHO_OFF, ERROR_MSG]),
            Ok(vec![
                Some("alice".into()),
                None,
                Some("test-password".into()),
                None
            ])
        );
    }

    #[test]
    fn unknown_or_out_of_range_conversations_fail_without_answers() {
        assert_eq!(ask(&[PROMPT_ECHO_OFF, 7]), Err(CONV_ERR));
        assert_eq!(ask(&[]), Err(CONV_ERR));
        assert_eq!(ask(&[TEXT_INFO; MAX_MESSAGES + 1]), Err(CONV_ERR));
    }

    #[test]
    fn only_refused_sign_ins_are_unauthorized() {
        for code in [AUTH_ERR, USER_UNKNOWN, ACCT_EXPIRED, NEW_AUTHTOK_REQD] {
            assert_eq!(refusal(code), AuthError::Unauthorized);
        }
        for code in [BUF_ERR, CONV_ERR, 9, 28] {
            assert_eq!(refusal(code), AuthError::Internal);
        }
    }
}
