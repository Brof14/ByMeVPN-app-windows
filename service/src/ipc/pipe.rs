//! Named pipe transport.
//!
//! The pipe is local-only (`PIPE_REJECT_REMOTE_CLIENTS`), owned by SYSTEM and
//! covered by an explicit DACL that grants access to SYSTEM and interactive
//! users only. Identity is nevertheless checked per connection in `peer`,
//! because an ACL answers "may this token open the pipe", not "is this the
//! installed client".
//!
//! Every read and write is bounded by a deadline implemented with overlapped
//! I/O, so a client that connects and stalls cannot pin a worker thread.

use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::protocol::{
    decode_body, encode_frame, frame_body_len, Frame, ProtocolError, MAX_FRAME_BYTES,
};

/// Pipe path. A suffix in the name would be guessable by other users, so the
/// ACL and identity check are the boundary, not obscurity.
pub const PIPE_NAME: &str = "\\\\.\\pipe\\bymevpn-service-v1";
/// Concurrent connections, matching the number of pipe instances.
pub const MAX_INSTANCES: u32 = 4;
/// Per-operation deadline.
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client may take to connect.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// How long a client keeps retrying while every pipe instance is busy.
///
/// A busy pipe is not a stopped service, and it used to be reported as one:
/// the client read "no VPN" from a transport error and threw away a working
/// tunnel.
pub const CONNECT_WAIT: Duration = Duration::from_millis(1500);
/// `ERROR_PIPE_BUSY`: every instance exists but all are connected.
const ERROR_PIPE_BUSY: u32 = 231;
/// Buffer handed to the pipe driver. Larger than one frame so a whole frame
/// fits in a single write.
const PIPE_BUFFER: u32 = (MAX_FRAME_BYTES as u32) + 64;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;

/// DACL: SYSTEM and interactive users get full access; nobody else gets a
/// handle. Remote clients are refused by the pipe flag below.
const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;IU)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeError {
    Timeout,
    Closed,
    Io(u32),
    Protocol(ProtocolError),
}

impl From<ProtocolError> for PipeError {
    fn from(error: ProtocolError) -> Self {
        PipeError::Protocol(error)
    }
}

impl std::fmt::Display for PipeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PipeError::Timeout => write!(f, "pipe operation timed out"),
            PipeError::Closed => write!(f, "peer closed the pipe"),
            PipeError::Io(code) => write!(f, "pipe I/O failed ({code})"),
            PipeError::Protocol(error) => write!(f, "protocol error: {error}"),
        }
    }
}

/// One connected pipe instance with an overlapped event.
pub struct PipeStream {
    handle: HANDLE,
    event: HANDLE,
}

unsafe impl Send for PipeStream {}

impl PipeStream {
    pub fn new(handle: HANDLE) -> Result<Self, PipeError> {
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(PipeError::Io(unsafe { GetLastError() }));
        }
        Ok(Self { handle, event })
    }

    pub fn raw(&self) -> HANDLE {
        self.handle
    }

    /// Reads one frame, enforcing the length cap before allocating.
    pub fn read_frame(&self) -> Result<Frame, PipeError> {
        let deadline = Instant::now() + IO_TIMEOUT;
        let mut prefix = [0u8; 4];
        self.read_exact(&mut prefix, deadline)?;
        let len = frame_body_len(prefix)?;
        let mut body = vec![0u8; len];
        self.read_exact(&mut body, deadline)?;
        Ok(decode_body(&body)?)
    }

    /// Writes one frame; fails if the encoded frame exceeds the limit.
    pub fn write_frame(&self, frame: &Frame) -> Result<(), PipeError> {
        let bytes = encode_frame(frame)?;
        let deadline = Instant::now() + IO_TIMEOUT;
        self.write_all(&bytes, deadline)
    }

    fn read_exact(&self, buffer: &mut [u8], deadline: Instant) -> Result<(), PipeError> {
        let mut filled = 0usize;
        while filled < buffer.len() {
            let mut read: u32 = 0;
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) if !remaining.is_zero() => remaining,
                _ => return Err(PipeError::Timeout),
            };
            unsafe { ResetEvent(self.event) };
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = self.event;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buffer[filled..].as_mut_ptr(),
                    (buffer.len() - filled) as u32,
                    &mut read,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error != ERROR_IO_PENDING {
                    return Err(PipeError::Io(error));
                }
                read = self.wait(remaining, &mut overlapped)?;
            }
            if read == 0 {
                return Err(PipeError::Closed);
            }
            filled += read as usize;
        }
        Ok(())
    }

    fn write_all(&self, buffer: &[u8], deadline: Instant) -> Result<(), PipeError> {
        let mut written_total = 0usize;
        while written_total < buffer.len() {
            let mut written: u32 = 0;
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) if !remaining.is_zero() => remaining,
                _ => return Err(PipeError::Timeout),
            };
            unsafe { ResetEvent(self.event) };
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = self.event;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    buffer[written_total..].as_ptr(),
                    (buffer.len() - written_total) as u32,
                    &mut written,
                    &mut overlapped,
                )
            };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error != ERROR_IO_PENDING {
                    return Err(PipeError::Io(error));
                }
                written = self.wait(remaining, &mut overlapped)?;
            }
            if written == 0 {
                return Err(PipeError::Closed);
            }
            written_total += written as usize;
        }
        Ok(())
    }

    fn wait(&self, remaining: Duration, overlapped: &mut OVERLAPPED) -> Result<u32, PipeError> {
        let millis = remaining.as_millis().min(u32::MAX as u128) as u32;
        let wait = unsafe { WaitForSingleObject(self.event, millis) };
        if wait != WAIT_OBJECT_0 {
            unsafe { CancelIoEx(self.handle, overlapped) };
            return Err(PipeError::Timeout);
        }
        let mut transferred: u32 = 0;
        let ok = unsafe { GetOverlappedResult(self.handle, overlapped, &mut transferred, 0) };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            return Err(PipeError::Io(error));
        }
        Ok(transferred)
    }
}

impl Drop for PipeStream {
    fn drop(&mut self) {
        unsafe {
            DisconnectNamedPipe(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

/// A listener that hands out one connected instance at a time.
pub struct PipeListener {
    first: bool,
}

impl PipeListener {
    pub fn new() -> Self {
        Self { first: true }
    }

    /// Creates an instance and waits briefly for a client.
    ///
    /// `Ok(None)` means nobody connected before the deadline; the caller
    /// should check its stop flag and call again.
    pub fn accept(&mut self) -> Result<Option<PipeStream>, PipeError> {
        let handle = unsafe { create_instance(self.first) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(PipeError::Io(unsafe { GetLastError() }));
        }
        self.first = false;

        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return Err(PipeError::Io(unsafe { GetLastError() }));
        }
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let connected = unsafe { ConnectNamedPipe(handle, &mut overlapped) };
        let ready = if connected != 0 {
            true
        } else {
            let error = unsafe { GetLastError() };
            if error == ERROR_PIPE_CONNECTED {
                true
            } else if error == ERROR_IO_PENDING {
                let wait =
                    unsafe { WaitForSingleObject(event, CONNECT_TIMEOUT.as_millis() as u32) };
                if wait == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, 0) != 0 }
                } else {
                    unsafe { CancelIoEx(handle, &overlapped) };
                    false
                }
            } else {
                false
            }
        };
        unsafe { windows_sys::Win32::Foundation::CloseHandle(event) };
        if !ready {
            unsafe {
                DisconnectNamedPipe(handle);
                windows_sys::Win32::Foundation::CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(PipeStream::new(handle)?))
    }
}

unsafe fn create_instance(first: bool) -> HANDLE {
    let name = wide(PIPE_NAME);
    let sddl = wide(PIPE_SDDL);
    let mut descriptor: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let converted = windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl.as_ptr(),
        1,
        &mut descriptor,
        std::ptr::null_mut(),
    );
    let mut attributes: windows_sys::Win32::Security::SECURITY_ATTRIBUTES = std::mem::zeroed();
    attributes.nLength =
        std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32;
    attributes.lpSecurityDescriptor = descriptor;
    attributes.bInheritHandle = 0;

    let mut flags = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        flags |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let handle = CreateNamedPipeW(
        name.as_ptr(),
        flags,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
        MAX_INSTANCES,
        PIPE_BUFFER,
        PIPE_BUFFER,
        0,
        &attributes,
    );
    if converted != 0 && !descriptor.is_null() {
        crate::wfp::free_security_descriptor(descriptor as *mut core::ffi::c_void);
    }
    handle
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Client side: opens the service pipe with a bounded wait.
pub fn connect_client() -> Result<PipeStream, PipeError> {
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING,
    };
    let name = wide(PIPE_NAME);
    let deadline = Instant::now() + CONNECT_WAIT;
    loop {
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            return PipeStream::new(handle);
        }
        let error = unsafe { GetLastError() };
        // Wait for a free instance instead of calling a busy service absent.
        if error == ERROR_PIPE_BUSY && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        return Err(PipeError::Io(error));
    }
}
