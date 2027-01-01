use std::{
    fmt,
    io::{ErrorKind, Read, Write},
    net::{Shutdown, TcpStream},
    os::windows::io::AsRawSocket,
    sync::{Arc, Weak},
    time::Duration,
};
use ureq::{
    unversioned::transport::{
        Buffers, ConnectionDetails, LazyBuffers, NextTimeout, ShutdownHandle, Transport,
    },
    Error,
};

struct Active(TcpStream);

impl ShutdownHandle for Active {
    fn shutdown(&self) {
        use windows_sys::Win32::System::IO::CancelIoEx;
        let _ = self.0.shutdown(Shutdown::Both);
        // В Windows shutdown не всегда прерывает уже ожидающий recv.
        unsafe {
            CancelIoEx(self.0.as_raw_socket() as _, std::ptr::null());
        }
    }
}

pub(super) struct DirectTcp {
    stream: Arc<Active>,
    buffers: LazyBuffers,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

impl fmt::Debug for DirectTcp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DirectTcp")
    }
}

impl DirectTcp {
    pub(super) fn new(stream: TcpStream, details: &ConnectionDetails<'_>) -> Result<Self, Error> {
        let stream = Arc::new(Active(stream));
        (details.register_shutdown)(Arc::downgrade(&stream) as Weak<dyn ShutdownHandle>)?;
        Ok(Self {
            stream,
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            read_timeout: None,
            write_timeout: None,
        })
    }

    fn set_timeout(
        previous: &mut Option<Duration>,
        timeout: NextTimeout,
        set: impl FnOnce(Option<Duration>) -> std::io::Result<()>,
    ) -> Result<(), Error> {
        if timeout.after.is_zero() {
            return Err(Error::Timeout(timeout.reason));
        }
        let next = timeout.not_zero().map(|d| *d);
        if *previous != next {
            set(next)?;
            *previous = next;
        }
        Ok(())
    }

    fn io_error(err: std::io::Error, timeout: NextTimeout) -> Error {
        match err.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Error::Timeout(timeout.reason),
            _ => Error::Io(err),
        }
    }
}

impl Transport for DirectTcp {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        Self::set_timeout(&mut self.write_timeout, timeout, |t| {
            self.stream.0.set_write_timeout(t)
        })?;
        (&self.stream.0)
            .write_all(&self.buffers.output()[..amount])
            .map_err(|err| Self::io_error(err, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        Self::set_timeout(&mut self.read_timeout, timeout, |t| {
            self.stream.0.set_read_timeout(t)
        })?;
        let input = self.buffers.input_append_buf();
        let count = (&self.stream.0)
            .read(input)
            .map_err(|err| Self::io_error(err, timeout))?;
        self.buffers.input_appended(count);
        Ok(count > 0)
    }

    fn is_open(&mut self) -> bool {
        if self.stream.0.set_nonblocking(true).is_err() {
            return false;
        }
        // После полного HTTP-ответа в сокете не должно остаться чужих данных.
        let idle =
            matches!(self.stream.0.peek(&mut [0u8]), Err(e) if e.kind() == ErrorKind::WouldBlock);
        self.stream.0.set_nonblocking(false).is_ok() && idle
    }
}
