//! Ties the life of every child process to this one with a Win32 job object.

use std::{
    io, mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr, thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject,
    },
    Threading::GetCurrentProcess,
};

/// A job that Windows kills when its only handle closes, with this process inside.
///
/// Being inside, whatever Termhaus starts is born in the job: there is no moment at which a shell or
/// one of its children could escape. The handle closes when Termhaus ends for any reason, including
/// a crash or the Task Manager.
///
/// The exception is the apps of the Microsoft Store, such as its PowerShell. Windows starts them
/// outside of the job, and their children too.
///
/// It must not close earlier, because that would kill Termhaus too. Hence `ManuallyDrop`.
pub struct Job(mem::ManuallyDrop<OwnedHandle>);

impl Job {
    pub fn enclose_current_process() -> io::Result<Self> {
        // SAFETY: both arguments are optional. Without security attributes no child inherits the
        // handle, so this process holds the only one.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle was just created and nothing else owns it.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };

        // SAFETY: the structure is plain data, and all zeros means "no limits".
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` is the structure that this information class expects, with its size.
        let limited = unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                mem::size_of_val(&limits) as u32,
            )
        };
        if limited == 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: both handles are valid; the one of the current process needs no closing.
        if unsafe { AssignProcessToJobObject(handle.as_raw_handle(), GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(mem::ManuallyDrop::new(handle)))
    }

    /// Waits until this process is the only one left in the job, at most for `timeout`.
    pub fn wait_for_children(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.active_processes() > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The number of processes in the job, or 0 if Windows doesn't tell.
    fn active_processes(&self) -> u32 {
        // SAFETY: the structure is plain data, for which all zeros is valid.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { mem::zeroed() };
        // SAFETY: `info` is the structure that this information class fills, with its size.
        unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                mem::size_of_val(&info) as u32,
                ptr::null_mut(),
            );
        }
        info.ActiveProcesses
    }
}

/// Tests that start processes have to call this first. Otherwise a test that fails could leave some
/// running.
#[cfg(test)]
pub fn enclose_tests() {
    static JOB: std::sync::OnceLock<Job> = std::sync::OnceLock::new();
    JOB.get_or_init(|| Job::enclose_current_process().unwrap());
}
