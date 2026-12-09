use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;
use tokio::io::{unix::AsyncFd, Interest};
use tokio::time::{timeout_at, Instant};

pub(crate) struct RouteEvents(AsyncFd<OwnedFd>);

impl RouteEvents {
  pub(crate) fn open() -> io::Result<Self> {
    // A read-only routing socket subscribes to IPv4 and IPv6 route and interface messages.
    let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
    if fd < 0 {
      return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0
      || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0
    {
      return Err(io::Error::last_os_error());
    }
    // OwnedFd keeps the same open descriptor for the life of AsyncFd.
    Ok(Self(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?))
  }

  async fn read_change(&self) -> io::Result<()> {
    // All Darwin routing message headers start with length, version and type.
    let mut header = [0u8; 4];
    loop {
      let n = self.0
        .async_io(Interest::READABLE, |fd| {
          let n = unsafe {
            libc::recv(fd.as_raw_fd(), header.as_mut_ptr().cast(), header.len(), 0)
          };
          if n < 0 {
            return Err(io::Error::last_os_error());
          }
          Ok(n as usize)
        })
        .await?;
      if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
      }
      if n == header.len() && is_route_change(header) {
        return Ok(());
      }
    }
  }

  pub(crate) async fn next_change(&self) -> io::Result<()> {
    self.read_change().await?;
    let limit = Instant::now() + Duration::from_secs(2);
    loop {
      let quiet = (Instant::now() + Duration::from_millis(400)).min(limit);
      match timeout_at(quiet, self.read_change()).await {
        Ok(result) => result?,
        Err(_) => return Ok(()),
      }
      if Instant::now() >= limit {
        return Ok(());
      }
    }
  }
}

fn is_route_change(header: [u8; 4]) -> bool {
  i32::from(header[2]) == libc::RTM_VERSION
    && matches!(i32::from(header[3]),
      libc::RTM_ADD | libc::RTM_DELETE | libc::RTM_CHANGE |
      libc::RTM_IFINFO | libc::RTM_IFINFO2 | libc::RTM_NEWADDR | libc::RTM_DELADDR)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::os::unix::net::UnixDatagram;

  #[tokio::test]
  async fn route_notification_is_event_driven_and_ignores_queries() {
    let (input, output) = UnixDatagram::pair().unwrap();
    output.set_nonblocking(true).unwrap();
    let fd = OwnedFd::from(output);
    let events = RouteEvents(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.unwrap());
    input.send(&[4, 0, libc::RTM_VERSION as u8, libc::RTM_GET as u8]).unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(30), events.read_change()).await.is_err());
    input.send(&[4, 0, libc::RTM_VERSION as u8, libc::RTM_ADD as u8]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), events.next_change()).await.unwrap().unwrap();
  }
}
