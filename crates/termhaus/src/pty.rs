//! The pseudo console of `alacritty_terminal`, without its stalls.

use std::{io, sync::Arc};

use alacritty_terminal::{
    event::{OnResize, WindowSize},
    tty::{self, ChildEvent, EventedPty, EventedReadWrite},
};
use polling::{
    Event, PollMode, Poller,
    os::iocp::{CompletionPacket, PollerIocpExt},
};

/// Tells the event loop of `alacritty_terminal` that there may be more output after every read.
///
/// The event loop pauses every 64 KiB to let others use the screen, and trusts that it will be told
/// if there is more. But on Windows it is only told about the output that arrives after having found
/// none. Without this, what follows a long output would wait until the user presses a key.
pub struct Pty {
    inner: tty::Pty,
    poller: Option<Arc<Poller>>,
}

impl Pty {
    pub fn new(inner: tty::Pty) -> Self {
        Self {
            inner,
            poller: None,
        }
    }
}

impl io::Read for Pty {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.reader().read(buffer)?;
        if read > 0
            && let Some(poller) = &self.poller
        {
            let more = Event::readable(tty::PTY_READ_WRITE_TOKEN);
            poller.post(CompletionPacket::new(more))?;
        }
        Ok(read)
    }
}

impl EventedReadWrite for Pty {
    type Reader = Self;
    type Writer = <tty::Pty as EventedReadWrite>::Writer;

    unsafe fn register(
        &mut self,
        poller: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.poller = Some(poller.clone());
        // SAFETY: the caller promises the same that `inner` asks for.
        unsafe { self.inner.register(poller, interest, mode) }
    }

    fn reregister(
        &mut self,
        poller: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.inner.reregister(poller, interest, mode)
    }

    fn deregister(&mut self, poller: &Arc<Poller>) -> io::Result<()> {
        self.poller = None;
        self.inner.deregister(poller)
    }

    fn reader(&mut self) -> &mut Self::Reader {
        self
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.inner.writer()
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.inner.next_child_event()
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, size: WindowSize) {
        self.inner.on_resize(size);
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Read, time::Duration};

    use polling::Events;

    use super::*;
    use crate::job::enclose_tests;

    #[test]
    fn announces_the_output_that_is_left() {
        enclose_tests();
        let options = tty::Options {
            shell: Some(tty::Shell::new("cmd.exe".to_owned(), vec!["/d".to_owned()])),
            ..Default::default()
        };
        let size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 0,
            cell_height: 0,
        };
        let mut pty = Pty::new(tty::new(&options, size, 0).unwrap());
        let poller = Arc::new(Poller::new().unwrap());
        // SAFETY: `pty` is deregistered below, before it is dropped.
        unsafe { pty.register(&poller, Event::readable(0), PollMode::Level) }.unwrap();

        // The whole greeting arrives at once, but it must be possible to read it in small parts.
        let mut greeting = Vec::<u8>::new();
        let mut events = Events::new();
        while greeting.len() < 16 {
            events.clear();
            let announced = poller.wait(&mut events, Some(Duration::from_secs(60)));
            assert_ne!(announced.unwrap(), 0, "stalled after {greeting:?}");
            let mut byte = [0];
            let read = pty.reader().read(&mut byte).unwrap();
            greeting.extend(&byte[..read]);
        }

        pty.deregister(&poller).unwrap();
    }
}
