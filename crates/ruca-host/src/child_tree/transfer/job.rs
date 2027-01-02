//! The supervisor waits on a pipe until this non-inheritable job owns it.
//! Keep the job handle until every one of its processes has exited.
use super::{Child, Instant, io, pause, reap};
use std::{
    io::Write,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::System::JobObjects::*;

pub(super) struct Tree(OwnedHandle);

impl Tree {
    pub(super) fn attach(child: &mut Child) -> io::Result<Self> {
        // SAFETY: the owned handle is new and the live child handle remains
        // valid until after assignment. All structures and sizes agree.
        let job = unsafe {
            let raw = CreateJobObjectW(ptr::null(), ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
            {
                return Err(io::Error::last_os_error());
            }
            job
        };
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Missing start gate"))?
            .write_all(&[1])?;
        Ok(Self(job))
    }

    pub(super) fn exited(&mut self, child: &mut Child) -> io::Result<Option<bool>> {
        child.try_wait().map(|status| status.map(|s| s.success()))
    }

    pub(super) fn stop(self, child: &mut Child, until: Instant) -> io::Result<()> {
        let raw = self.0.as_raw_handle();
        // SAFETY: this handle owns only the clone tree and stays open for
        // the lifetime of the accounting query.
        let stopped = unsafe { TerminateJobObject(raw, 1) };
        reap(child, until)?;
        loop {
            // SAFETY: the output parameter points to the indicated structure.
            let mut counts: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe {
                QueryInformationJobObject(
                    raw,
                    JobObjectBasicAccountingInformation,
                    (&raw mut counts).cast(),
                    size_of_val(&counts) as u32,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if counts.ActiveProcesses == 0 {
                return Ok(());
            }
            if stopped == 0 {
                return Err(io::Error::other("Could not stop the clone job"));
            }
            pause(until)?;
        }
    }
}
