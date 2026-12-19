//! A persistent local request/reply connection for companions using a little-endian u32 byte count in both directions.
use std::io::{self, ErrorKind};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Instant;

use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_NO_MORE_FILES, ERROR_PIPE_BUSY, HANDLE, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_READ_DATA, FILE_SHARE_NONE, FILE_WRITE_DATA, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, PWSTR};

use super::poll::Outcome;

pub(super) struct Client<'a> {
    prefix: &'a str,
    executables: &'a [&'a str],
    connection: Option<Connection>,
}

impl<'a> Client<'a> {
    pub(super) fn new(prefix: &'a str, executables: &'a [&'a str]) -> Self {
        Self { prefix, executables, connection: None }
    }

    pub(super) fn connected(&self) -> bool {
        self.connection.is_some()
    }

    pub(super) fn request(&mut self, command: &[u8], max_reply: usize, deadline: Instant, stage: &mut Outcome) -> io::Result<Vec<u8>> {
        *stage = Outcome::Connect;
        if self.connection.is_none() {
            self.connection = Some(self.discover(deadline)?);
        }
        let result = self.connection.as_ref().unwrap().exchange(command, max_reply, deadline, stage);
        if result.is_err() {
            // A timed-out exchange can leave a partial frame or a late reply. The collector decides when to reconnect.
            self.connection = None;
        }
        result
    }

    fn discover(&self, deadline: Instant) -> io::Result<Connection> {
        remaining_ms(deadline)?;
        // The snapshot is only taken on (re)connect; a healthy poll uses the already verified handle.
        let processes = unsafe { OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?.0) };
        let snapshot = HANDLE(processes.as_raw_handle());
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        unsafe { Process32FirstW(snapshot, &mut entry)? };
        let mut connection = None;
        let mut listeners = 0;
        let mut error = io::Error::new(ErrorKind::NotFound, "no companion with its local named pipe enabled");
        loop {
            remaining_ms(deadline)?;
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let image = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if self.executables.iter().any(|name| name.eq_ignore_ascii_case(&image)) {
                let name = format!(r"\\.\pipe\{}.{}", self.prefix, entry.th32ProcessID);
                match Connection::open(&name, entry.th32ProcessID, self.executables) {
                    Ok(found) => {
                        listeners += 1;
                        connection = Some(found);
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => {
                        if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) || e.kind() == ErrorKind::PermissionDenied {
                            listeners += 1;
                        }
                        error = e;
                    }
                }
                if listeners > 1 {
                    return Err(io::Error::new(ErrorKind::AlreadyExists, "multiple companion instances have local named pipes enabled"));
                }
            }
            if let Err(e) = unsafe { Process32NextW(snapshot, &mut entry) } {
                if e.code() != ERROR_NO_MORE_FILES.to_hresult() {
                    return Err(e.into());
                }
                break;
            }
        }
        connection.ok_or(error)
    }
}

fn remaining_ms(deadline: Instant) -> io::Result<u32> {
    let nanos = deadline.saturating_duration_since(Instant::now()).as_nanos();
    if nanos == 0 {
        return Err(ErrorKind::TimedOut.into());
    }
    Ok(nanos.div_ceil(1_000_000).min(u128::from(u32::MAX - 1)) as u32)
}

struct Connection {
    file: OwnedHandle,
    event: OwnedHandle,
}

enum Transfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl Connection {
    fn open(name: &str, expected_pid: u32, executables: &[&str]) -> io::Result<Self> {
        // Identification SQOS lets an elevated client read from a less privileged provider without lending it impersonation rights.
        let file = unsafe {
            OwnedHandle::from_raw_handle(
                CreateFileW(
                    &HSTRING::from(name),
                    FILE_READ_DATA.0 | FILE_WRITE_DATA.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )?
                .0,
            )
        };
        let mut pid = 0;
        unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut pid)? };
        if pid != expected_pid {
            return Err(io::Error::new(ErrorKind::PermissionDenied, "the pipe is owned by another process"));
        }
        // Check the server image again after connecting, in case the PID was recycled after discovery.
        let process = unsafe { OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?.0) };
        let mut image = vec![0u16; 32768];
        let mut len = image.len() as u32;
        unsafe { QueryFullProcessImageNameW(HANDLE(process.as_raw_handle()), PROCESS_NAME_WIN32, PWSTR(image.as_mut_ptr()), &mut len)? };
        let path = String::from_utf16_lossy(&image[..len as usize]);
        let image = Path::new(&path).file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !executables.iter().any(|name| image.eq_ignore_ascii_case(name)) {
            return Err(io::Error::new(ErrorKind::PermissionDenied, "unexpected pipe server executable"));
        }
        let event = unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0) };
        Ok(Self { file, event })
    }

    fn exchange(&self, command: &[u8], max_reply: usize, deadline: Instant, stage: &mut Outcome) -> io::Result<Vec<u8>> {
        *stage = Outcome::WriteRequest;
        let length = u32::try_from(command.len()).map_err(|_| ErrorKind::InvalidInput)?;
        let mut frame = length.to_le_bytes().to_vec();
        frame.extend_from_slice(command);
        let mut remaining = frame.as_slice();
        while !remaining.is_empty() {
            let n = self.transfer(Transfer::Write(remaining), deadline)?;
            remaining = &remaining[n..];
        }
        *stage = Outcome::ReadFrameLength;
        let mut prefix = [0; 4];
        self.read_exact(&mut prefix, deadline)?;
        let length = u32::from_le_bytes(prefix) as usize;
        if length == 0 || length > max_reply {
            return Err(io::Error::new(ErrorKind::InvalidData, "invalid pipe response length"));
        }
        *stage = Outcome::ReadBody;
        let mut bytes = vec![0; length];
        self.read_exact(&mut bytes, deadline)?;
        Ok(bytes)
    }

    fn read_exact(&self, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self.transfer(Transfer::Read(bytes), deadline)?;
            bytes = &mut bytes[n..];
        }
        Ok(())
    }

    fn transfer(&self, buffer: Transfer<'_>, deadline: Instant) -> io::Result<usize> {
        remaining_ms(deadline)?;
        let file = HANDLE(self.file.as_raw_handle());
        let mut op = OVERLAPPED { hEvent: HANDLE(self.event.as_raw_handle()), ..Default::default() };
        let mut count = 0;
        // The slice, OVERLAPPED and event outlive completion, including on a timeout or a race with cancellation.
        let result = unsafe {
            match buffer {
                Transfer::Read(bytes) => ReadFile(file, Some(bytes), None, Some(&mut op)),
                Transfer::Write(bytes) => WriteFile(file, Some(bytes), None, Some(&mut op)),
            }
        };
        match result {
            Ok(()) => unsafe { GetOverlappedResult(file, &op, &mut count, false)? },
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let completed = remaining_ms(deadline).and_then(|ms| {
                    unsafe { GetOverlappedResultEx(file, &op, &mut count, ms, false) }.map_err(|e| {
                        let error = io::Error::from(e);
                        if error.raw_os_error() == Some(WAIT_TIMEOUT.0 as i32) { ErrorKind::TimedOut.into() } else { error }
                    })
                });
                if let Err(error) = completed {
                    // CancelIoEx requests cancellation but does not wait for it. Drain before returning either borrowed address to Rust.
                    unsafe {
                        let _ = CancelIoEx(file, Some(&op));
                        let _ = GetOverlappedResult(file, &op, &mut count, true);
                    }
                    return Err(error);
                }
            }
            Err(e) => return Err(e.into()),
        }
        remaining_ms(deadline)?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(count as usize)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::time::Duration;

    use windows::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS};

    use super::*;

    pub(in crate::hardware) fn listen(prefix: &str) -> (String, File) {
        let path = format!(r"\\.\pipe\{prefix}.{}", std::process::id());
        let server = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(&path),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                8192,
                8192,
                0,
                None,
            )
        };
        assert!(!server.is_invalid(), "{}", io::Error::last_os_error());
        (path, unsafe { File::from_raw_handle(server.0) })
    }

    pub(in crate::hardware) fn accept(server: &File) {
        if let Err(e) = unsafe { ConnectNamedPipe(HANDLE(server.as_raw_handle()), None) } {
            assert_eq!(e.code(), ERROR_PIPE_CONNECTED.to_hresult());
        }
    }

    fn command(server: &mut File) {
        let mut request = [0; 10];
        server.read_exact(&mut request).unwrap();
        assert_eq!(&request[..4], &6u32.to_le_bytes());
        assert_eq!(&request[4..], b"LATEST");
    }

    pub(in crate::hardware) fn exe() -> String {
        std::env::current_exe().unwrap().file_name().unwrap().to_str().unwrap().to_string()
    }

    #[test]
    fn a_real_pipe_reuses_one_connection_and_rejects_invalid_framing_and_peer_identity() {
        let prefix = "TMR.Test.Persistent";
        let (path, mut server) = listen(prefix);
        let executable = exe();
        let names = [executable.as_str()];
        assert!(matches!(Connection::open(&path, u32::MAX, &names), Err(e) if e.kind() == ErrorKind::PermissionDenied));
        drop(server);
        let (_, handle) = listen(prefix);
        server = handle;
        let worker = std::thread::spawn(move || {
            accept(&server);
            for value in [17, 29] {
                command(&mut server);
                server.write_all(&[2, 0]).unwrap();
                server.write_all(&[0, 0, value]).unwrap();
                server.write_all(&[value + 1]).unwrap();
            }
            command(&mut server);
            server.write_all(&1025u32.to_le_bytes()).unwrap();
        });
        let mut client = Client::new(prefix, &names);
        let mut stage = Outcome::Connect;
        let deadline = Instant::now() + Duration::from_secs(4);
        assert_eq!(client.request(b"LATEST", 1024, deadline, &mut stage).unwrap(), [17, 18]);
        assert_eq!(client.request(b"LATEST", 1024, deadline, &mut stage).unwrap(), [29, 30]);
        assert_eq!(client.request(b"LATEST", 1024, deadline, &mut stage).unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(stage, Outcome::ReadFrameLength);
        assert!(client.connection.is_none());
        worker.join().unwrap();
    }

    #[test]
    fn a_stalled_partial_frame_is_cancelled_and_the_next_request_reconnects() {
        let prefix = "TMR.Test.Timeout";
        let (_, mut server) = listen(prefix);
        let (finish, done) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            accept(&server);
            command(&mut server);
            server.write_all(&[2, 0, 0, 0, 21]).unwrap();
            let _ = done.recv_timeout(Duration::from_secs(5));
            let _ = server.write_all(&[42]);
        });
        let executable = exe();
        let names = [executable.as_str()];
        let mut client = Client::new(prefix, &names);
        // Establish the verified handle before starting the timeout clock.
        client.connection = Some(client.discover(Instant::now() + Duration::from_secs(3)).unwrap());
        let mut stage = Outcome::Connect;
        let error = client.request(b"LATEST", 32, Instant::now() + Duration::from_millis(300), &mut stage).unwrap_err();
        assert_eq!((error.kind(), stage), (ErrorKind::TimedOut, Outcome::ReadBody));
        assert!(client.connection.is_none());
        finish.send(()).unwrap();
        worker.join().unwrap();

        let (_, mut server) = listen(prefix);
        let worker = std::thread::spawn(move || {
            accept(&server);
            command(&mut server);
            server.write_all(&[1, 0, 0, 0, 99]).unwrap();
        });
        assert_eq!(client.request(b"LATEST", 32, Instant::now() + Duration::from_secs(4), &mut stage).unwrap(), [99]);
        worker.join().unwrap();
    }
}
