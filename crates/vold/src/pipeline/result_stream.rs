use std::{
    fs::File,
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt},
    },
};

/// Take ownership of the caller's dedicated result stream before launching children.
pub fn private_result_stream(file: File) -> io::Result<File> {
    let fd = file.as_raw_fd();
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid result stream");
    let access = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if access < 0 || flags < 0 || access & libc::O_ACCMODE == libc::O_RDONLY {
        return Err(invalid());
    }
    let meta = file.metadata()?;
    let kind = meta.file_type();
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o7777 != 0o600
        || !(kind.is_fifo() || kind.is_file())
    {
        return Err(invalid());
    }
    for standard in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(standard, stat.as_mut_ptr()) } == 0 {
            let stat = unsafe { stat.assume_init() };
            if (meta.dev(), meta.ino()) == (stat.st_dev, stat.st_ino) {
                return Err(invalid());
            }
        } else if io::Error::last_os_error().raw_os_error() != Some(libc::EBADF) {
            return Err(invalid());
        }
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}
