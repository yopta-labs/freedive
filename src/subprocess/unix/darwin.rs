//! Darwin can close all unlisted descriptors atomically at spawn, even with a very high open-file limit.
use std::{
    ffi::CString,
    io::{PipeReader, PipeWriter},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
    process::Command,
    ptr,
};

use super::{HelperError, Process};

fn checked(result: libc::c_int) -> Result<(), HelperError> {
    if result == 0 {
        Ok(())
    } else {
        Err(HelperError::SpawnFailed)
    }
}

pub(in crate::subprocess) fn spawn(
    command: Command,
    stdin: PipeReader,
    stdout: PipeWriter,
) -> Result<Process, HelperError> {
    // The supervisor creates macOS helpers with an empty environment and no working directory override.
    if command.get_current_dir().is_some() || command.get_envs().next().is_some() {
        return Err(HelperError::SpawnFailed);
    }
    let program = command.get_program();
    let args = std::iter::once(program)
        .chain(command.get_args())
        .map(|arg| CString::new(arg.as_bytes()).map_err(|_| HelperError::SpawnFailed))
        .collect::<Result<Vec<_>, _>>()?;
    let argv = args
        .iter()
        .map(|arg| arg.as_ptr().cast_mut())
        .chain([ptr::null_mut()])
        .collect::<Vec<_>>();
    let envp = [ptr::null_mut()];
    let mut attr = ptr::null_mut();
    let mut actions = ptr::null_mut();
    // SAFETY: the validated C strings, descriptor owners and initialized spawn objects outlive the call.
    unsafe {
        checked(libc::posix_spawnattr_init(&mut attr))?;
        if let Err(err) = checked(libc::posix_spawn_file_actions_init(&mut actions)) {
            libc::posix_spawnattr_destroy(&mut attr);
            return Err(err);
        }
        let result = (|| {
            let flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT
                | libc::POSIX_SPAWN_SETPGROUP
                | libc::POSIX_SPAWN_SETSIGDEF;
            let mut signals = std::mem::zeroed();
            checked(libc::sigemptyset(&mut signals))?;
            checked(libc::sigaddset(&mut signals, libc::SIGPIPE))?;
            checked(libc::posix_spawnattr_setsigdefault(&mut attr, &signals))?;
            checked(libc::posix_spawnattr_setflags(&mut attr, flags as _))?;
            checked(libc::posix_spawnattr_setpgroup(&mut attr, 0))?;
            checked(libc::posix_spawn_file_actions_adddup2(
                &mut actions,
                stdin.as_raw_fd(),
                0,
            ))?;
            checked(libc::posix_spawn_file_actions_adddup2(
                &mut actions,
                stdout.as_raw_fd(),
                1,
            ))?;
            checked(libc::posix_spawn_file_actions_addopen(
                &mut actions,
                2,
                c"/dev/null".as_ptr(),
                libc::O_WRONLY,
                0,
            ))?;
            let mut pid = 0;
            let mut launch = |path: &std::ffi::CStr| {
                libc::posix_spawn(
                    &mut pid,
                    path.as_ptr(),
                    &actions,
                    &attr,
                    argv.as_ptr(),
                    envp.as_ptr(),
                )
            };
            if program.as_bytes().contains(&b'/') {
                checked(launch(&args[0]))?;
            } else {
                // Match Darwin's default search path after env_clear, independent of the parent PATH.
                let mut found = false;
                for dir in ["/usr/bin", "/bin"] {
                    let file = Path::new(dir).join(program);
                    let path = CString::new(file.as_os_str().as_bytes())
                        .map_err(|_| HelperError::SpawnFailed)?;
                    match launch(&path) {
                        0 => {
                            found = true;
                            break;
                        }
                        libc::ENOENT | libc::EACCES | libc::ENOTDIR => continue,
                        _ => return Err(HelperError::SpawnFailed),
                    }
                }
                if !found {
                    return Err(HelperError::SpawnFailed);
                }
            }
            Ok(Process(pid))
        })();
        libc::posix_spawn_file_actions_destroy(&mut actions);
        libc::posix_spawnattr_destroy(&mut attr);
        result
    }
}
