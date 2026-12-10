use std::{fs::File, io, os::fd::AsRawFd};

/// Take ownership of the caller's dedicated result stream before launching children.
pub fn private_result_stream(file: File) -> io::Result<File> {
    let fd = file.as_raw_fd();
    let access = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if access < 0 || flags < 0 || access & libc::O_ACCMODE == libc::O_RDONLY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid result stream",
        ));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}
