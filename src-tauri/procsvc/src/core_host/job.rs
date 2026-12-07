use super::wide;
use std::{
    fs::File,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Security::SECURITY_ATTRIBUTES,
    System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
};

pub(super) struct Child {
    job: OwnedHandle,
    pub process: Arc<OwnedHandle>,
    pub pid: u32,
}
fn ok(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Child {
    /// JOB_LIST 在创建进程时绑定 Job。即使服务在 CreateProcessW 返回前退出，内核也由 Job 回收。
    pub fn spawn(exe: &Path, dir: &Path) -> io::Result<(Self, File)> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            ok(SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as _,
            ))?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 1,
            };
            let (mut rd, mut wr) = (null_mut(), null_mut());
            ok(CreatePipe(&mut rd, &mut wr, &sa, 0))?;
            let reader = File::from_raw_handle(rd);
            let writer = OwnedHandle::from_raw_handle(wr);
            let mut bytes = 0;
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
            let mut attrs = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let attr = attrs.as_mut_ptr().cast();
            ok(InitializeProcThreadAttributeList(attr, 2, 0, &mut bytes))?;
            let result = (|| {
                let jobs = [job.as_raw_handle()];
                let inherited = [writer.as_raw_handle()];
                for (key, handle) in [
                    (PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs),
                    (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited),
                ] {
                    ok(UpdateProcThreadAttribute(
                        attr,
                        0,
                        key as _,
                        handle.as_ptr().cast(),
                        size_of::<HANDLE>(),
                        null_mut(),
                        null(),
                    ))?;
                }
                let mut si: STARTUPINFOEXW = zeroed();
                si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as _;
                si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                si.StartupInfo.hStdOutput = writer.as_raw_handle();
                si.StartupInfo.hStdError = writer.as_raw_handle();
                si.lpAttributeList = attr;
                // 完整 exe 路径由 lpApplicationName 指定；配置和工作目录由服务固定。
                let mut cmd = wide(std::ffi::OsStr::new("mihomo.exe -d . -f config.yaml"));
                let mut pi: PROCESS_INFORMATION = zeroed();
                ok(CreateProcessW(
                    wide(exe.as_os_str()).as_ptr(),
                    cmd.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    wide(dir.as_os_str()).as_ptr(),
                    &si.StartupInfo,
                    &mut pi,
                ))?;
                drop(OwnedHandle::from_raw_handle(pi.hThread));
                Ok((
                    Self {
                        job,
                        process: Arc::new(OwnedHandle::from_raw_handle(pi.hProcess)),
                        pid: pi.dwProcessId,
                    },
                    reader,
                ))
            })();
            DeleteProcThreadAttributeList(attr);
            result
        }
    }
    /// A successful request is an acknowledgement about the original process
    /// handle, not merely about sending TerminateJobObject.
    pub fn stop_confirmed(&self) -> io::Result<()> {
        // SAFETY: our original Job and process handles outlive both calls.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_OBJECT_0 { return Ok(()); }
            let kill = ok(TerminateJobObject(self.job.as_raw_handle(), 1));
            match WaitForSingleObject(self.process.as_raw_handle(), 3000) {
                WAIT_OBJECT_0 => Ok(()),
                windows_sys::Win32::Foundation::WAIT_TIMEOUT => Err(kill.err().unwrap_or_else(||
                    io::Error::new(io::ErrorKind::TimedOut, "未能确认旧内核退出"))),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    pub fn exit_code(&self) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code);
            Some(code)
        }
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        // Final process/service teardown is best effort; explicit STOP uses
        // stop_confirmed before releasing ownership and returning a response.
        let _ = self.stop_confirmed();
    }
}
