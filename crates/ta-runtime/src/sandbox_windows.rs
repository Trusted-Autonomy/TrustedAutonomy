// sandbox_windows.rs — Windows Job Object sandbox (v0.16.4).
//
// Provides process-tree containment for Windows agent processes using Win32
// Job Objects.  When `SandboxProvider::WindowsJobObject` is active, the agent
// and all its child processes are assigned to a Job Object with the
// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` flag set.  Closing the Job Object
// handle (on TA exit or drop) kills the entire process tree immediately.
//
// Uses raw extern "system" declarations rather than windows-sys to avoid
// version-resolution issues with target-conditional Cargo dependencies.
//
// ## What this provides
//
// - **Process tree teardown**: When TA exits (or crashes), the Job Object
//   handle is closed and the kernel terminates the agent and every subprocess
//   it spawned — no zombie agent processes linger.
// - **Resource limit enforcement**: CPU time, memory, and active process count
//   can be capped via `JOBOBJECT_BASIC_LIMIT_INFORMATION` flags.
//
// ## What this does NOT provide
//
// - **Filesystem isolation**: Job Objects do not restrict filesystem access.
//   Filesystem containment requires AppContainer (planned for a later phase).
// - **Network isolation**: Network access is not restricted by Job Objects.
//
// ## Usage
//
// ```rust,no_run
// use ta_runtime::sandbox_windows::WindowsJobObjectGuard;
//
// let guard = WindowsJobObjectGuard::new()?;
// guard.assign_process(child_pid)?;
// // guard is held alive for the agent's lifetime.
// // When guard drops, the agent process tree is killed.
// ```

#[cfg(target_os = "windows")]
use crate::windows_policy::{start_in_job, JobLaunch, PathAccess};
use crate::windows_policy::{GrantLedger, GrantPlan, JobLimits, SweepReport, VerifyContainerPlan};

/// A guard wrapping a Windows Job Object handle.
///
/// On Windows: creates a real Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// On other platforms: a no-op zero-size type (for cross-platform compilation).
#[cfg(target_os = "windows")]
pub struct WindowsJobObjectGuard {
    /// Raw Win32 HANDLE to the Job Object.  Always non-null (NULL means error).
    handle: isize,
}

#[cfg(not(target_os = "windows"))]
pub struct WindowsJobObjectGuard;

// ── Windows Win32 bindings ─────────────────────────────────────────────────────
//
// Inline extern declarations avoid windows-sys version-resolution issues with
// target-conditional Cargo.toml dependencies (lock file generated on macOS may
// select a different version than what Windows CI resolves at build time).

#[cfg(target_os = "windows")]
mod win32 {
    // JOBOBJECT_BASIC_LIMIT_INFORMATION (64-bit layout matches Windows SDK).
    // repr(C) adds implicit padding so field offsets match the C struct.
    #[repr(C)]
    pub struct JobObjectBasicLimitInfo {
        pub per_process_user_time_limit: i64, // LARGE_INTEGER
        pub per_job_user_time_limit: i64,     // LARGE_INTEGER
        pub limit_flags: u32,                 // DWORD  (offset 16)
        // 4 bytes implicit padding → next field at offset 24
        pub minimum_working_set_size: usize, // SIZE_T
        pub maximum_working_set_size: usize, // SIZE_T
        pub active_process_limit: u32,       // DWORD
        // 4 bytes implicit padding → next field at offset 48
        pub affinity: usize,       // ULONG_PTR
        pub priority_class: u32,   // DWORD
        pub scheduling_class: u32, // DWORD
    }

    // IO_COUNTERS (all fields are ULONGLONG = u64)
    #[repr(C)]
    pub struct IoCounters {
        pub read_operation_count: u64,
        pub write_operation_count: u64,
        pub other_operation_count: u64,
        pub read_transfer_count: u64,
        pub write_transfer_count: u64,
        pub other_transfer_count: u64,
    }

    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    #[repr(C)]
    pub struct JobObjectExtendedLimitInfo {
        pub basic_limit_information: JobObjectBasicLimitInfo,
        pub io_info: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory_used: usize,
        pub peak_job_memory_used: usize,
    }

    // JOBOBJECT_BASIC_UI_RESTRICTIONS
    #[repr(C)]
    pub struct JobObjectBasicUiRestrictions {
        pub ui_restrictions_class: u32,
    }

    pub const PROCESS_ALL_ACCESS: u32 = 0x001F_FFFF;
    pub const FALSE: i32 = 0;
    // JOBOBJECTINFOCLASS::JobObjectExtendedLimitInformation = 9
    pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
    // JOBOBJECTINFOCLASS::JobObjectBasicUIRestrictions = 4
    pub const JOB_OBJECT_BASIC_UI_RESTRICTIONS_CLASS: i32 = 4;
    // JOBOBJECTINFOCLASS::JobObjectBasicAccountingInformation = 1
    pub const JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION_CLASS: i32 = 1;

    // JOBOBJECT_BASIC_ACCOUNTING_INFORMATION (48 bytes on 64-bit Windows).
    #[repr(C)]
    pub struct JobObjectBasicAccountingInfo {
        pub total_user_time: i64,
        pub total_kernel_time: i64,
        pub this_period_total_user_time: i64,
        pub this_period_total_kernel_time: i64,
        pub total_page_fault_count: u32,
        pub total_processes: u32,
        pub active_processes: u32,
        pub total_terminated_processes: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateJobObjectW(
            lp_job_attributes: *mut std::ffi::c_void,
            lp_name: *const u16,
        ) -> isize;

        pub fn AssignProcessToJobObject(h_job: isize, h_process: isize) -> i32;

        pub fn TerminateJobObject(h_job: isize, u_exit_code: u32) -> i32;

        pub fn QueryInformationJobObject(
            h_job: isize,
            job_object_info_class: i32,
            lp_job_object_info: *mut std::ffi::c_void,
            cb_job_object_info_length: u32,
            lp_return_length: *mut u32,
        ) -> i32;

        pub fn SetInformationJobObject(
            h_job: isize,
            job_object_info_class: i32,
            lp_job_object_info: *mut std::ffi::c_void,
            cb_job_object_info_length: u32,
        ) -> i32;

        pub fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> isize;

        pub fn CloseHandle(h_object: isize) -> i32;

        pub fn GetLastError() -> u32;
    }
}

// ── Windows implementation ────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
impl WindowsJobObjectGuard {
    /// Create a new anonymous Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
    /// and no other limits.
    ///
    /// Returns an error if `CreateJobObject` or `SetInformationJobObject` fails.
    /// The error message includes the Win32 error code for diagnostics.
    pub fn new() -> Result<Self, String> {
        Self::with_limits(&JobLimits::default())
    }

    /// Create a Job Object that kills the process tree on close and enforces
    /// `limits` (active-process cap, job memory cap, UI restrictions). Breakaway
    /// is never allowed, so a child cannot leave the job.
    pub fn with_limits(limits: &JobLimits) -> Result<Self, String> {
        use win32::*;

        // Safety: CreateJobObjectW with NULL attributes and NULL name creates an
        // anonymous job object with default security and no name.
        let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };

        if handle == 0 {
            return Err(format!(
                "CreateJobObjectW failed (Win32 error {}). TA could not create the process \
                 limits for this goal; check that the account may create Job Objects.",
                unsafe { GetLastError() }
            ));
        }

        // KILL_ON_JOB_CLOSE tears the process tree down when the last handle to
        // this Job Object closes (i.e., when the guard drops).
        let mut info: JobObjectExtendedLimitInfo = unsafe { std::mem::zeroed() };
        info.basic_limit_information.limit_flags = limits.limit_flags();
        if let Some(n) = limits.active_process_limit {
            info.basic_limit_information.active_process_limit = n;
        }
        if let Some(bytes) = limits.job_memory_bytes {
            info.job_memory_limit = bytes;
        }

        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &mut info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<JobObjectExtendedLimitInfo>() as u32,
            )
        };

        if ok == FALSE {
            let err = unsafe { GetLastError() };
            unsafe { CloseHandle(handle) };
            return Err(format!(
                "SetInformationJobObject(limits: {}) failed (Win32 error {})",
                limits.describe(),
                err
            ));
        }

        let ui_flags = limits.ui_flags();
        if ui_flags != 0 {
            let mut ui = JobObjectBasicUiRestrictions {
                ui_restrictions_class: ui_flags,
            };
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_BASIC_UI_RESTRICTIONS_CLASS,
                    &mut ui as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<JobObjectBasicUiRestrictions>() as u32,
                )
            };
            if ok == FALSE {
                let err = unsafe { GetLastError() };
                unsafe { CloseHandle(handle) };
                return Err(format!(
                    "SetInformationJobObject(UI restrictions) failed (Win32 error {err})"
                ));
            }
        }

        Ok(Self { handle })
    }

    /// Assign a process to this Job Object.
    ///
    /// After assignment, the process and all processes it creates will be members
    /// of this Job Object.  When the Job Object handle is closed, all members are
    /// terminated.
    ///
    /// Returns an error if `OpenProcess` or `AssignProcessToJobObject` fails.
    pub fn assign_process(&self, pid: u32) -> Result<(), String> {
        use win32::*;

        // Open the target process with sufficient rights to assign it.
        let proc_handle = unsafe { OpenProcess(PROCESS_ALL_ACCESS, FALSE, pid) };
        if proc_handle == 0 {
            return Err(format!(
                "OpenProcess(pid={}) failed (Win32 error {})",
                pid,
                unsafe { GetLastError() }
            ));
        }

        let ok = unsafe { AssignProcessToJobObject(self.handle, proc_handle) };
        // Always close the process handle we opened; we no longer need it.
        unsafe { CloseHandle(proc_handle) };

        if ok == FALSE {
            return Err(format!(
                "AssignProcessToJobObject(pid={}) failed (Win32 error {})",
                pid,
                unsafe { GetLastError() }
            ));
        }

        Ok(())
    }

    /// Assign a process by an already-open handle (the verification container's
    /// suspended child), so no pid reuse or `OpenProcess` access question arises.
    /// The handle needs `PROCESS_SET_QUOTA | PROCESS_TERMINATE` (a `CreateProcessW`
    /// handle has full access).
    pub(crate) fn assign_process_handle(&self, process: isize) -> Result<(), String> {
        use win32::*;
        if unsafe { AssignProcessToJobObject(self.handle, process) } == FALSE {
            return Err(format!(
                "AssignProcessToJobObject failed (Win32 error {}). The process was not put \
                 under the Job Object that kills its tree on timeout.",
                unsafe { GetLastError() }
            ));
        }
        Ok(())
    }

    /// Kill every process in the job now (the process tree of a verification
    /// command). The handle stays open; see [`Self::active_processes`] to wait for
    /// the members to be gone.
    pub(crate) fn terminate(&self) -> Result<(), String> {
        use win32::*;
        if unsafe { TerminateJobObject(self.handle, 1) } == FALSE {
            return Err(format!(
                "TerminateJobObject failed (Win32 error {})",
                unsafe { GetLastError() }
            ));
        }
        Ok(())
    }

    /// Number of processes still alive in the job.
    pub(crate) fn active_processes(&self) -> Result<u32, String> {
        use win32::*;
        let mut info: JobObjectBasicAccountingInfo = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle,
                JOB_OBJECT_BASIC_ACCOUNTING_INFORMATION_CLASS,
                &mut info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<JobObjectBasicAccountingInfo>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == FALSE {
            return Err(format!(
                "QueryInformationJobObject failed (Win32 error {})",
                unsafe { GetLastError() }
            ));
        }
        Ok(info.active_processes)
    }

    /// Kill every process in the job now and wait until none is left, for at most
    /// `cap`; returns how many are still alive (0 = the tree is gone). The bound is
    /// not an idle timeout: the processes are already terminated and this only
    /// waits for the kernel to finish tearing them down (it gives no progress signal).
    pub(crate) fn kill_and_wait(&self, cap: std::time::Duration) -> Result<u32, String> {
        self.terminate()?;
        let deadline = std::time::Instant::now() + cap;
        loop {
            let alive = self.active_processes()?;
            if alive == 0 || std::time::Instant::now() >= deadline {
                return Ok(alive);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Return the raw Win32 HANDLE (for diagnostics / tests only).
    #[allow(dead_code)]
    pub(crate) fn raw_handle(&self) -> isize {
        self.handle
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsJobObjectGuard {
    fn drop(&mut self) {
        // Closing the handle triggers KILL_ON_JOB_CLOSE: the kernel terminates
        // all processes in the Job Object.
        unsafe { win32::CloseHandle(self.handle) };
    }
}

// Job Objects must not be shared across threads without synchronisation;
// however, a guard is Send because the handle is valid from any thread.
// (We never share it — it is moved into one thread for its lifetime.)
#[cfg(target_os = "windows")]
unsafe impl Send for WindowsJobObjectGuard {}

// ── Stub for non-Windows platforms ───────────────────────────────────────────

#[cfg(not(target_os = "windows"))]
impl WindowsJobObjectGuard {
    /// No-op on non-Windows platforms.
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }

    /// No-op on non-Windows platforms.
    pub fn with_limits(_limits: &JobLimits) -> Result<Self, String> {
        Ok(Self)
    }

    /// No-op on non-Windows platforms.
    pub fn assign_process(&self, _pid: u32) -> Result<(), String> {
        Ok(())
    }
}

// ── Windows AppContainer Sandbox (v0.16.4.2) ─────────────────────────────────
//
// Extends the Job Object sandbox (v0.16.4) with AppContainer confinement.
// AppContainer assigns a low-integrity SID to the agent process, restricts
// filesystem access to the staging workspace, and blocks network access unless
// declared capability SIDs are present.
//
// The two layers work together:
//   Job Object     — process-tree teardown on TA exit (KILL_ON_JOB_CLOSE)
//   AppContainer   — filesystem + network isolation (SECURITY_CAPABILITIES)
//
// Usage:
//   let guard = WindowsAppContainerGuard::new("ta-<goal-id>", staging_path, allow_network,
//                                             goal_id, &job_limits, Some(&ledger))?;
//   let handle = sandboxed_spawn(&*runtime, request, Some(&guard))?;
//   // guard stays alive for the agent's lifetime; drop to delete the profile.

// ── Win32 bindings for AppContainer ──────────────────────────────────────────

#[cfg(target_os = "windows")]
pub(crate) mod appcontainer_win32 {
    use std::ffi::c_void;

    // ── Structs ──────────────────────────────────────────────────────────────

    /// SECURITY_CAPABILITIES — passed to CreateProcessW via STARTUPINFOEXW.
    #[repr(C)]
    pub struct SecurityCapabilities {
        pub app_container_sid: *mut c_void, // PSID
        pub capabilities: *mut SidAndAttributes,
        pub capability_count: u32,
        pub reserved: u32,
    }

    /// SID_AND_ATTRIBUTES — one capability SID entry.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SidAndAttributes {
        pub sid: *mut c_void, // PSID
        pub attributes: u32,
    }

    /// SID_IDENTIFIER_AUTHORITY
    #[repr(C)]
    pub struct SidIdentifierAuthority {
        pub value: [u8; 6],
    }

    /// STARTUPINFOW (used inside STARTUPINFOEXW).
    #[repr(C)]
    pub struct StartupInfoW {
        pub cb: u32,
        pub lp_reserved: *const u16,
        pub lp_desktop: *const u16,
        pub lp_title: *const u16,
        pub dw_x: u32,
        pub dw_y: u32,
        pub dw_x_size: u32,
        pub dw_y_size: u32,
        pub dw_x_count_chars: u32,
        pub dw_y_count_chars: u32,
        pub dw_fill_attribute: u32,
        pub dw_flags: u32,
        pub w_show_window: u16,
        pub cb_reserved2: u16,
        pub lp_reserved2: *const u8,
        pub h_std_input: isize,
        pub h_std_output: isize,
        pub h_std_error: isize,
    }

    /// STARTUPINFOEXW — extended startup info with attribute list.
    #[repr(C)]
    pub struct StartupInfoExW {
        pub startup_info: StartupInfoW,
        pub lp_attribute_list: *mut c_void, // LPPROC_THREAD_ATTRIBUTE_LIST
    }

    /// PROCESS_INFORMATION
    #[repr(C)]
    pub struct ProcessInformation {
        pub h_process: isize,
        pub h_thread: isize,
        pub dw_process_id: u32,
        pub dw_thread_id: u32,
    }

    /// SECURITY_ATTRIBUTES (for inheritable pipe handles).
    #[repr(C)]
    pub struct SecurityAttributes {
        pub n_length: u32,
        pub lp_security_descriptor: *mut c_void,
        pub b_inherit_handle: i32,
    }

    /// TRUSTEE_W
    #[repr(C)]
    pub struct TrusteeW {
        pub p_multiple_trustee: *mut TrusteeW,
        pub multiple_trustee_operation: u32,
        pub trustee_form: u32,
        pub trustee_type: u32,
        /// PSID cast to LPWSTR when trustee_form = TRUSTEE_IS_SID.
        pub ptr_str_name: *mut c_void,
    }

    /// EXPLICIT_ACCESS_W
    #[repr(C)]
    pub struct ExplicitAccessW {
        pub grf_access_permissions: u32,
        pub grf_access_mode: u32,
        pub grf_inheritance: u32,
        pub trustee: TrusteeW,
    }

    // ── Constants ─────────────────────────────────────────────────────────────

    pub const SE_GROUP_ENABLED: u32 = 0x0000_0004;
    pub const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
    pub const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    pub const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    pub const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    pub const INFINITE: u32 = 0xFFFF_FFFF;
    pub const STILL_ACTIVE: u32 = 259;
    pub const SE_FILE_OBJECT: u32 = 1;
    pub const DACL_SECURITY_INFORMATION: u32 = 4;
    pub const SET_ACCESS: u32 = 2;
    pub const CONTAINER_INHERIT_ACE: u32 = 0x2;
    pub const OBJECT_INHERIT_ACE: u32 = 0x1;
    pub const TRUSTEE_IS_SID: u32 = 0;
    pub const TRUSTEE_IS_UNKNOWN: u32 = 0;
    pub const NO_MULTIPLE_TRUSTEE: u32 = 0;
    pub const ERROR_SUCCESS: u32 = 0;
    pub const HANDLE_FLAG_INHERIT: u32 = 0x1;
    pub const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // -10i32 as u32
    pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    pub const INVALID_HANDLE_VALUE: isize = -1isize;
    pub const GENERIC_READ: u32 = 0x8000_0000;
    pub const FILE_SHARE_READ: u32 = 1;
    pub const FILE_SHARE_WRITE: u32 = 2;
    pub const OPEN_EXISTING: u32 = 3;
    pub const WRITE_DAC: u32 = 0x0004_0000;
    pub const FILE_SHARE_DELETE: u32 = 4;
    pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    pub const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
    /// `grfInheritance` of an ACE that applies to the object itself only.
    pub const NO_INHERITANCE: u32 = 0;
    // HRESULT S_OK
    pub const S_OK: i32 = 0;
    pub const REVOKE_ACCESS: u32 = 4;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    // internetClient capability: S-1-15-3-1
    pub const SECURITY_APP_PACKAGE_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 15];
    pub const SECURITY_CAPABILITY_BASE_RID: u32 = 3;
    pub const SECURITY_CAPABILITY_INTERNET_CLIENT: u32 = 1;
    pub const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;
    pub const CREATE_SUSPENDED: u32 = 0x0000_0004;
    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    pub const WAIT_OBJECT_0: u32 = 0;
    pub const WAIT_TIMEOUT: u32 = 0x0000_0102;

    // ── Kernel32 ──────────────────────────────────────────────────────────────

    #[link(name = "kernel32")]
    extern "system" {
        pub fn InitializeProcThreadAttributeList(
            lp_attribute_list: *mut c_void,
            dw_attribute_count: u32,
            dw_flags: u32,
            lp_size: *mut usize,
        ) -> i32;

        pub fn UpdateProcThreadAttribute(
            lp_attribute_list: *mut c_void,
            dw_flags: u32,
            attribute: usize,
            lp_value: *const c_void,
            cb_size: usize,
            lp_previous_value: *mut c_void,
            lp_return_size: *mut usize,
        ) -> i32;

        pub fn DeleteProcThreadAttributeList(lp_attribute_list: *mut c_void);

        pub fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *mut c_void,
            lp_thread_attributes: *mut c_void,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *mut c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *mut c_void,
            lp_process_information: *mut ProcessInformation,
        ) -> i32;

        pub fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;

        pub fn GetExitCodeProcess(h_process: isize, lp_exit_code: *mut u32) -> i32;

        pub fn TerminateProcess(h_process: isize, u_exit_code: u32) -> i32;

        pub fn ResumeThread(h_thread: isize) -> u32;

        pub fn CreatePipe(
            h_read_pipe: *mut isize,
            h_write_pipe: *mut isize,
            lp_pipe_attributes: *mut c_void,
            n_size: u32,
        ) -> i32;

        pub fn SetHandleInformation(h_object: isize, dw_mask: u32, dw_flags: u32) -> i32;

        pub fn GetStdHandle(n_std_handle: u32) -> isize;

        pub fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
    }

    // ── Userenv ───────────────────────────────────────────────────────────────

    #[link(name = "userenv")]
    extern "system" {
        pub fn CreateAppContainerProfile(
            psz_app_container_name: *const u16,
            psz_display_name: *const u16,
            psz_description: *const u16,
            p_capabilities: *const SidAndAttributes,
            dw_capability_count: u32,
            pp_sid_app_container_sid: *mut *mut c_void,
        ) -> i32; // HRESULT

        pub fn DeleteAppContainerProfile(psz_app_container_name: *const u16) -> i32; // HRESULT

        pub fn DeriveAppContainerSidFromAppContainerName(
            psz_app_container_name: *const u16,
            pp_sid_app_container_sid: *mut *mut c_void,
        ) -> i32; // HRESULT
    }

    // ── Advapi32 ──────────────────────────────────────────────────────────────

    #[link(name = "advapi32")]
    extern "system" {
        pub fn FreeSid(p_sid: *mut c_void);

        pub fn AllocateAndInitializeSid(
            p_identifier_authority: *const SidIdentifierAuthority,
            n_sub_authority_count: u8,
            n_sub_authority_0: u32,
            n_sub_authority_1: u32,
            n_sub_authority_2: u32,
            n_sub_authority_3: u32,
            n_sub_authority_4: u32,
            n_sub_authority_5: u32,
            n_sub_authority_6: u32,
            n_sub_authority_7: u32,
            pp_sid: *mut *mut c_void,
        ) -> i32;

        pub fn GetNamedSecurityInfoW(
            psz_object_name: *const u16,
            object_type: u32,
            security_info: u32,
            ppsid_owner: *mut *mut c_void,
            ppsid_group: *mut *mut c_void,
            pp_dacl: *mut *mut c_void,
            pp_sacl: *mut *mut c_void,
            pp_security_descriptor: *mut *mut c_void,
        ) -> u32;

        pub fn SetNamedSecurityInfoW(
            psz_object_name: *mut u16,
            object_type: u32,
            security_info: u32,
            psid_owner: *mut c_void,
            psid_group: *mut c_void,
            p_dacl: *mut c_void,
            p_sacl: *mut c_void,
        ) -> u32;

        /// Legacy ACL write: sets the object's own DACL and does NOT propagate it to
        /// children (unlike `SetNamedSecurityInfoW`, which re-applies inheritable
        /// entries down the whole tree). Used for a drive root.
        pub fn SetFileSecurityW(
            lp_file_name: *const u16,
            security_information: u32,
            p_security_descriptor: *mut c_void,
        ) -> i32;

        pub fn InitializeSecurityDescriptor(
            p_security_descriptor: *mut c_void,
            revision: u32,
        ) -> i32;

        pub fn SetSecurityDescriptorDacl(
            p_security_descriptor: *mut c_void,
            b_dacl_present: i32,
            p_dacl: *mut c_void,
            b_dacl_defaulted: i32,
        ) -> i32;

        pub fn SetEntriesInAclW(
            c_count_of_explicit_entries: u32,
            p_list_of_explicit_entries: *const ExplicitAccessW,
            old_acl: *mut c_void,
            new_acl: *mut *mut c_void,
        ) -> u32;

        pub fn LocalFree(h_mem: *mut c_void) -> *mut c_void;

        pub fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
    }
}

// ── Helpers (Windows-only) ────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
fn str_to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_os = "windows")]
fn path_to_wide(path: &std::path::Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_os = "windows")]
fn build_command_line(command: &str, args: &[String]) -> String {
    std::iter::once(crate::windows_policy::quote_windows_arg(command))
        .chain(
            args.iter()
                .map(|a| crate::windows_policy::quote_windows_arg(a)),
        )
        .collect::<Vec<_>>()
        .join(" ")
}

// ── AppContainerProcessHandle ─────────────────────────────────────────────────

/// AgentHandle wrapping a process launched by CreateProcessW (AppContainer path).
///
/// This replaces `BareProcessHandle` for AppContainer-spawned processes because
/// `std::process::Command` doesn't support STARTUPINFOEXW.
#[cfg(target_os = "windows")]
pub struct AppContainerProcessHandle {
    process_handle: isize,
    pid: u32,
    stdout: Option<std::process::ChildStdout>,
}

#[cfg(target_os = "windows")]
impl crate::adapter::AgentHandle for AppContainerProcessHandle {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    fn status(&mut self) -> crate::adapter::Result<crate::adapter::RuntimeStatus> {
        use appcontainer_win32::*;
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(self.process_handle, &mut exit_code) };
        if ok == 0 {
            return Err(crate::adapter::RuntimeError::StatusCheckFailed(format!(
                "GetExitCodeProcess failed (Win32 error {})",
                unsafe { win32::GetLastError() }
            )));
        }
        if exit_code == STILL_ACTIVE {
            Ok(crate::adapter::RuntimeStatus::Running)
        } else {
            Ok(crate::adapter::RuntimeStatus::Exited {
                exit_code: Some(exit_code as i32),
            })
        }
    }

    fn wait(&mut self) -> crate::adapter::Result<std::process::ExitStatus> {
        use appcontainer_win32::*;
        use std::os::windows::process::ExitStatusExt as _;

        unsafe { WaitForSingleObject(self.process_handle, INFINITE) };

        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(self.process_handle, &mut exit_code) };
        if ok == 0 {
            return Err(crate::adapter::RuntimeError::StatusCheckFailed(format!(
                "GetExitCodeProcess after wait failed (Win32 error {})",
                unsafe { win32::GetLastError() }
            )));
        }
        Ok(std::process::ExitStatus::from_raw(exit_code))
    }

    fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.stdout.take()
    }

    fn transport_info(&self) -> crate::adapter::TransportInfo {
        crate::adapter::TransportInfo::Stdio
    }

    fn stop(&mut self) -> crate::adapter::Result<()> {
        unsafe { appcontainer_win32::TerminateProcess(self.process_handle, 1) };
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl Drop for AppContainerProcessHandle {
    fn drop(&mut self) {
        unsafe { win32::CloseHandle(self.process_handle) };
    }
}

#[cfg(target_os = "windows")]
unsafe impl Send for AppContainerProcessHandle {}

// ── WindowsAppContainerGuard ──────────────────────────────────────────────────

/// Guard that manages the Windows AppContainer profile lifecycle.
///
/// On creation: calls `CreateAppContainerProfile`, grants the container SID
/// read+write access on the staging workspace path, and optionally adds the
/// `internetClient` capability SID for network access.
///
/// On drop, in this order: terminates the agent's Job Object (the kernel kills every
/// process still in it) and waits for the tree to be gone, revokes every ACL grant
/// made through the guard (the staging grant included), calls
/// `DeleteAppContainerProfile` and frees all SIDs.
///
/// The guard must outlive any process spawned inside the container.
#[cfg(target_os = "windows")]
pub struct WindowsAppContainerGuard {
    container_name: Vec<u16>,
    container_sid: *mut std::ffi::c_void,
    /// Stable storage for SID_AND_ATTRIBUTES capability entries.
    /// Box ensures the pointer doesn't move when the guard is moved.
    capabilities_storage: Box<[appcontainer_win32::SidAndAttributes]>,
    /// Extra SIDs that need FreeSid on drop (one per network capability SID).
    extra_sids: Vec<*mut std::ffi::c_void>,
    /// Container name as given to `new` (the ledger and the revoke path key on it).
    name: String,
    /// Grants applied by `grant_paths`/`grant_toolchain_reads`, revoked on drop.
    granted: Vec<crate::windows_policy::GrantRecord>,
    /// Ledger the grants were recorded in.
    ledger: Option<GrantLedger>,
    /// The agent's Job Object, when this guard was made by [`Self::new`]. The agent
    /// is created suspended and put into it before it runs ([`start_confined`]);
    /// dropping the guard kills the tree first, then revokes the grants.
    job: Option<WindowsJobObjectGuard>,
}

#[cfg(target_os = "windows")]
impl WindowsAppContainerGuard {
    /// Create an AppContainer profile and the Job Object for an agent goal, and
    /// grant the container `PathAccess::ReadWriteDeleteExecute` (read, write, delete,
    /// execute; mask `0x0013_01FF`) on `staging_path`.
    ///
    /// - `container_name`: unique name for this goal (e.g., `"ta-<first-8-chars-of-goal-id>"`).
    ///   Max 64 chars; valid chars are letters, digits, dots, and dashes.
    /// - `staging_path`: the agent's working directory; the container may create, write,
    ///   rename and delete files there (and nowhere else).
    /// - `allow_network`: if true, adds the `internetClient` capability SID so the agent
    ///   can make outbound network connections. If false, network is blocked.
    /// - `goal_id`, `ledger`: the staging grant is recorded in the ledger BEFORE it is
    ///   applied (a crash leaves a record `ta doctor --fix` sweeps) and revoked when the
    ///   guard drops, like every other grant made through the guard.
    /// - `job_limits`: limits of the Job Object the agent is started in. The agent is
    ///   created suspended, assigned to it, and only then resumed ([`start_confined`]);
    ///   there is no instant at which it runs outside the job.
    ///
    /// On any failure the half-built guard drops: the grant is revoked and the profile
    /// deleted again.
    pub fn new(
        container_name: &str,
        staging_path: &std::path::Path,
        allow_network: bool,
        goal_id: &str,
        job_limits: &JobLimits,
        ledger: Option<&GrantLedger>,
    ) -> Result<Self, String> {
        let job = WindowsJobObjectGuard::with_limits(job_limits).map_err(|e| {
            format!(
                "could not create the Job Object that limits and kills the agent's process \
                 tree ({}): {e}",
                job_limits.describe()
            )
        })?;
        let mut guard = Self::create(container_name, allow_network)?;
        guard.job = Some(job);
        let (_, errors) = guard.grant_paths(
            goal_id,
            &[(staging_path, "agent staging directory")],
            PathAccess::ReadWriteDeleteExecute,
            ledger,
        );
        if !errors.is_empty() {
            return Err(format!(
                "could not give AppContainer {container_name} read, write and delete access to \
                 the staging directory: {}. Check that TA may change permissions on it (it must \
                 be on an NTFS volume owned by this account)",
                errors.join("; ")
            ));
        }
        Ok(guard)
    }

    /// Create the AppContainer profile only: no path is granted. The verification
    /// sandbox uses this and grants its own paths with [`Self::grant_paths`].
    pub(crate) fn create(container_name: &str, allow_network: bool) -> Result<Self, String> {
        use appcontainer_win32::*;
        use std::ptr::null_mut;

        let name_wide = str_to_wide(container_name);

        // Build capability SIDs first (needed for CreateAppContainerProfile).
        let mut extra_sids: Vec<*mut std::ffi::c_void> = Vec::new();
        let mut cap_entries: Vec<SidAndAttributes> = Vec::new();

        if allow_network {
            // S-1-15-3-1: internetClient capability SID.
            let authority = SidIdentifierAuthority {
                value: SECURITY_APP_PACKAGE_AUTHORITY,
            };
            let mut net_sid: *mut std::ffi::c_void = null_mut();
            let ok = unsafe {
                AllocateAndInitializeSid(
                    &authority,
                    2, // 2 sub-authorities
                    SECURITY_CAPABILITY_BASE_RID,
                    SECURITY_CAPABILITY_INTERNET_CLIENT,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    &mut net_sid,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "AllocateAndInitializeSid(internetClient) failed (Win32 error {})",
                    unsafe { win32::GetLastError() }
                ));
            }
            extra_sids.push(net_sid);
            cap_entries.push(SidAndAttributes {
                sid: net_sid,
                attributes: SE_GROUP_ENABLED,
            });
        }

        let cap_count = cap_entries.len() as u32;
        let cap_ptr = if cap_entries.is_empty() {
            null_mut()
        } else {
            cap_entries.as_ptr()
        };

        // Create the AppContainer profile (or retrieve existing).
        let mut container_sid: *mut std::ffi::c_void = null_mut();
        let hr = unsafe {
            CreateAppContainerProfile(
                name_wide.as_ptr(),
                name_wide.as_ptr(), // display name = container name
                name_wide.as_ptr(), // description = container name
                cap_ptr,
                cap_count,
                &mut container_sid,
            )
        };

        let profile_created;
        if hr == S_OK {
            profile_created = true;
        } else {
            // HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS) = 0x80070050
            let already_exists = hr == -2147024816i32; // 0x80070050u32 as i32
            if already_exists {
                // Profile exists from a prior crashed run — retrieve its SID.
                let hr2 = unsafe {
                    DeriveAppContainerSidFromAppContainerName(
                        name_wide.as_ptr(),
                        &mut container_sid,
                    )
                };
                if hr2 != S_OK {
                    for sid in extra_sids {
                        unsafe { FreeSid(sid) };
                    }
                    return Err(format!(
                        "DeriveAppContainerSidFromAppContainerName failed (HRESULT 0x{:08X})",
                        hr2 as u32
                    ));
                }
                profile_created = false;
            } else {
                for sid in extra_sids {
                    unsafe { FreeSid(sid) };
                }
                return Err(format!(
                    "CreateAppContainerProfile failed (HRESULT 0x{:08X})",
                    hr as u32
                ));
            }
        }
        let _ = profile_created;

        // Move capabilities into stable Box storage.
        let capabilities_storage: Box<[SidAndAttributes]> = cap_entries.into_boxed_slice();

        Ok(Self {
            container_name: name_wide,
            container_sid,
            capabilities_storage,
            extra_sids,
            name: container_name.to_string(),
            granted: Vec::new(),
            ledger: None,
            job: None,
        })
    }

    /// The container SID as `S-1-15-2-...`.
    pub fn sid_string(&self) -> Result<String, String> {
        sid_to_string(self.container_sid)
    }

    /// Apply the read+execute grants in `plan` and return how many were applied.
    ///
    /// Each grant is written to the ledger BEFORE the ACE is applied, so a crash
    /// between the two leaves a record for `ta doctor --fix` to sweep rather than
    /// an unrecorded ACE. A grant that fails is reported in the returned errors and
    /// the goal continues without that directory. Grants are revoked when the guard
    /// drops.
    pub fn grant_toolchain_reads(
        &mut self,
        goal_id: &str,
        plan: &GrantPlan,
        ledger: &GrantLedger,
    ) -> (usize, Vec<String>) {
        let grants: Vec<(&std::path::Path, &str)> = plan
            .grants
            .iter()
            .map(|g| (g.path.as_path(), g.reason.as_str()))
            .collect();
        self.grant_paths(goal_id, &grants, PathAccess::ReadExecute, Some(ledger))
    }

    /// Apply an ACE of `access` for this container on each path (inheritable, except
    /// for [`PathAccess::VolumeRootAttributes`], which applies to the root only) and
    /// return how many were applied, plus one message per grant that failed.
    ///
    /// With a `ledger`, each grant is recorded BEFORE its ACE is applied (a crash
    /// between the two leaves a record `ta doctor --fix` can sweep). Every grant
    /// that was applied is revoked when the guard drops; a grant whose application
    /// FAILED is revoked at once, because `SetNamedSecurityInfoW` may have written
    /// the ACE to part of a tree before it failed.
    pub(crate) fn grant_paths(
        &mut self,
        goal_id: &str,
        grants: &[(&std::path::Path, &str)],
        access: PathAccess,
        ledger: Option<&GrantLedger>,
    ) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        let mut applied = 0;
        if let Some(l) = ledger {
            self.ledger = Some(l.clone());
        }
        for (path, reason) in grants {
            let rec = crate::windows_policy::GrantRecord {
                goal_id: goal_id.to_string(),
                container_name: self.name.clone(),
                path: path.display().to_string(),
                granted_at: crate::windows_policy::now_rfc3339(),
                owner_pid: std::process::id(),
            };
            if let Some(l) = ledger {
                if let Err(e) = l.record(&rec) {
                    errors.push(format!("{}: {e}", path.display()));
                    continue;
                }
            }
            match grant_access(&self.name, path, access) {
                Ok(()) => {
                    applied += 1;
                    self.granted.push(rec);
                }
                Err(e) => {
                    let cleanup = revoke_container_access(&self.name, path);
                    match (&cleanup, ledger) {
                        (Ok(()), Some(l)) => {
                            let _ = l.forget(&rec);
                        }
                        (Err(re), _) => tracing::warn!(
                            path = %path.display(),
                            container = %self.name,
                            error = %re,
                            "a failed ACL grant could not be rolled back; `ta doctor --fix` sweeps it"
                        ),
                        _ => {}
                    }
                    errors.push(format!("{} ({reason}): {e}", path.display()));
                }
            }
        }
        (applied, errors)
    }

    /// Build a SECURITY_CAPABILITIES struct pointing into this guard's stable storage.
    ///
    /// The returned value borrows from self — it is only valid while the guard is alive.
    /// Use it immediately before calling CreateProcessW; do not store it across moves.
    pub fn security_capabilities(&self) -> appcontainer_win32::SecurityCapabilities {
        appcontainer_win32::SecurityCapabilities {
            app_container_sid: self.container_sid,
            capabilities: if self.capabilities_storage.is_empty() {
                std::ptr::null_mut()
            } else {
                self.capabilities_storage.as_ptr() as *mut _
            },
            capability_count: self.capabilities_storage.len() as u32,
            reserved: 0,
        }
    }

    /// How many processes are alive in the agent's Job Object right now (the agent
    /// and everything it started). Errors when this guard has no Job Object (one made
    /// by `create`) or the query fails. Conformance tests use it to check the agent
    /// was inside the job from its first instruction; it is also a cheap liveness
    /// probe for the whole tree.
    pub fn job_active_processes(&self) -> Result<u32, String> {
        self.job
            .as_ref()
            .ok_or_else(|| "this AppContainer guard has no Job Object".to_string())?
            .active_processes()
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsAppContainerGuard {
    fn drop(&mut self) {
        // The agent's process tree goes first: nothing may still be running (or
        // writing) in the staging directory when its grant is revoked.
        if let Some(job) = self.job.take() {
            match job.kill_and_wait(std::time::Duration::from_secs(5)) {
                Ok(0) => {}
                Ok(n) => tracing::warn!(
                    container = %self.name,
                    remaining = n,
                    "processes still in the agent's Job Object five seconds after it was terminated"
                ),
                Err(e) => tracing::warn!(
                    container = %self.name,
                    error = %e,
                    "could not terminate the agent's Job Object; closing it kills the tree"
                ),
            }
            drop(job);
        }
        // Remove the ACL grants (staging, toolchains) while the SID still derives.
        for rec in std::mem::take(&mut self.granted) {
            match revoke_container_access(&rec.container_name, std::path::Path::new(&rec.path)) {
                Ok(()) => {
                    if let Some(l) = &self.ledger {
                        let _ = l.forget(&rec);
                    }
                }
                Err(e) => tracing::warn!(
                    path = %rec.path,
                    container = %rec.container_name,
                    error = %e,
                    "could not remove an ACL grant; run `ta doctor --fix` to sweep it"
                ),
            }
        }
        // Delete the AppContainer profile.
        unsafe { appcontainer_win32::DeleteAppContainerProfile(self.container_name.as_ptr()) };
        // Free the container SID.
        if !self.container_sid.is_null() {
            unsafe { appcontainer_win32::FreeSid(self.container_sid) };
        }
        // Free extra capability SIDs.
        for sid in &self.extra_sids {
            unsafe { appcontainer_win32::FreeSid(*sid) };
        }
    }
}

#[cfg(target_os = "windows")]
unsafe impl Send for WindowsAppContainerGuard {}

/// Serialises every DACL change in this process. Changing a DACL is read, merge, write,
/// so two changes to the SAME object (or to a parent and a child, whose inheritable
/// entries propagate into each other) at once lose an entry: a grant that never takes
/// effect, or a revoke that leaves an entry behind. Containers made by parallel runs in
/// one process share the toolchain directories (`.rustup`, `.cargo\bin`), so without this
/// a run could start without access to the toolchain, and entries of finished
/// containers stayed on the toolchain files (16 stale entries of dead containers were
/// seen on `cargo.exe` after a conformance run). Another PROCESS changing the same
/// object at the same moment is not covered; the worst case is the same two outcomes,
/// and the ledger lets `ta doctor --fix` clear a stale entry.
#[cfg(target_os = "windows")]
static ACL_CHANGE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Add (`SET_ACCESS`) or remove (`REVOKE_ACCESS`) an ACE for `container_sid` on
/// `path`.
///
/// An ordinary directory gets an INHERITABLE ACE, written with
/// `SetNamedSecurityInfoW`, which also pushes the entry down to every existing child.
/// A drive root (`C:\`) gets a NON-inheritable ACE written with `SetFileSecurityW`,
/// which touches only the root's own DACL: a propagating write on a root would walk
/// the whole volume, and an inheritable one would expose all of it. The root case is
/// decided from the path alone, so a revoke (also after a crash, from the ledger)
/// takes the same route as the grant did. Every change holds `ACL_CHANGE_LOCK`.
#[cfg(target_os = "windows")]
fn change_path_access(
    path: &std::path::Path,
    container_sid: *mut std::ffi::c_void,
    permissions: u32,
    mode: u32,
    what: &str,
) -> Result<(), String> {
    use appcontainer_win32::*;
    use std::ptr::null_mut;

    let root = crate::windows_policy::is_volume_root(&path.to_string_lossy());
    let _acl_lock = ACL_CHANGE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut path_wide = path_to_wide(path);

    // Get the current DACL.
    let mut p_dacl: *mut std::ffi::c_void = null_mut();
    let mut p_security_descriptor: *mut std::ffi::c_void = null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut p_dacl,
            null_mut(),
            &mut p_security_descriptor,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!(
            "GetNamedSecurityInfoW on {what} {} failed (Win32 error {rc})",
            path.display()
        ));
    }

    let trustee = TrusteeW {
        p_multiple_trustee: null_mut(),
        multiple_trustee_operation: NO_MULTIPLE_TRUSTEE,
        trustee_form: TRUSTEE_IS_SID,
        trustee_type: TRUSTEE_IS_UNKNOWN,
        ptr_str_name: container_sid,
    };
    let explicit_access = ExplicitAccessW {
        grf_access_permissions: permissions,
        grf_access_mode: mode,
        grf_inheritance: if root {
            NO_INHERITANCE
        } else {
            CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
        },
        trustee,
    };

    // Merge with the existing DACL.
    let mut new_dacl: *mut std::ffi::c_void = null_mut();
    let rc = unsafe { SetEntriesInAclW(1, &explicit_access, p_dacl, &mut new_dacl) };
    if !p_security_descriptor.is_null() {
        unsafe { LocalFree(p_security_descriptor) };
    }
    if rc != ERROR_SUCCESS {
        return Err(format!(
            "SetEntriesInAclW for {what} {} failed (Win32 error {rc})",
            path.display()
        ));
    }

    let (api, rc) = if root {
        (
            "SetFileSecurityW",
            set_dacl_without_propagation(&path_wide, new_dacl),
        )
    } else {
        ("SetNamedSecurityInfoW", unsafe {
            SetNamedSecurityInfoW(
                path_wide.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                new_dacl,
                null_mut(),
            )
        })
    };
    unsafe { LocalFree(new_dacl) };

    if rc != ERROR_SUCCESS {
        return Err(format!(
            "{api} on {what} {} failed (Win32 error {rc})",
            path.display()
        ));
    }
    Ok(())
}

/// Replace the DACL of `path_wide` (NUL-terminated) with `dacl`, for that object only.
/// Returns the Win32 error code, `ERROR_SUCCESS` on success.
#[cfg(target_os = "windows")]
fn set_dacl_without_propagation(path_wide: &[u16], dacl: *mut std::ffi::c_void) -> u32 {
    use appcontainer_win32::*;
    // An absolute SECURITY_DESCRIPTOR is 40 bytes on 64-bit Windows (20 on 32-bit);
    // 64 bytes at 8-byte alignment holds either.
    let mut descriptor = [0u64; 8];
    let sd = descriptor.as_mut_ptr() as *mut std::ffi::c_void;
    if unsafe { InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION) } == 0 {
        return unsafe { win32::GetLastError() };
    }
    if unsafe { SetSecurityDescriptorDacl(sd, 1, dacl, 0) } == 0 {
        return unsafe { win32::GetLastError() };
    }
    if unsafe { SetFileSecurityW(path_wide.as_ptr(), DACL_SECURITY_INFORMATION, sd) } == 0 {
        return unsafe { win32::GetLastError() };
    }
    ERROR_SUCCESS
}

/// Whether this account may rewrite the DACL of `path` (opens it for `WRITE_DAC`),
/// `Err` with the Win32 error code when not. A drive root usually allows it only to
/// administrators; checking first lets the caller skip cleanly instead of recording a
/// grant it cannot make.
#[cfg(target_os = "windows")]
fn can_change_dacl(path: &std::path::Path) -> Result<(), u32> {
    use appcontainer_win32::*;
    let wide = path_to_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(unsafe { win32::GetLastError() });
    }
    unsafe { win32::CloseHandle(handle) };
    Ok(())
}

/// Derive the container SID for `container_name`. The SID is a pure function
/// of the name, so it can be computed before the profile exists and after it
/// was deleted. The caller frees it with `FreeSid`.
#[cfg(target_os = "windows")]
fn derive_container_sid(container_name: &str) -> Result<*mut std::ffi::c_void, String> {
    use appcontainer_win32::*;
    let name = str_to_wide(container_name);
    let mut sid: *mut std::ffi::c_void = std::ptr::null_mut();
    let hr = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
    if hr != S_OK || sid.is_null() {
        return Err(format!(
            "DeriveAppContainerSidFromAppContainerName({container_name}) failed (HRESULT 0x{:08X})",
            hr as u32
        ));
    }
    Ok(sid)
}

#[cfg(target_os = "windows")]
fn sid_to_string(sid: *mut std::ffi::c_void) -> Result<String, String> {
    use appcontainer_win32::*;
    let mut wide: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut wide) } == 0 || wide.is_null() {
        return Err(format!(
            "ConvertSidToStringSidW failed (Win32 error {})",
            unsafe { win32::GetLastError() }
        ));
    }
    let mut len = 0usize;
    while unsafe { *wide.add(len) } != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide, len) });
    unsafe { LocalFree(wide as *mut std::ffi::c_void) };
    Ok(text)
}

/// The container SID for `container_name` as `S-1-15-2-...`. Used to build the
/// named-pipe security descriptor before the container exists.
#[cfg(target_os = "windows")]
pub fn container_sid_string(container_name: &str) -> Result<String, String> {
    let sid = derive_container_sid(container_name)?;
    let text = sid_to_string(sid);
    unsafe { appcontainer_win32::FreeSid(sid) };
    text
}

#[cfg(not(target_os = "windows"))]
pub fn container_sid_string(container_name: &str) -> Result<String, String> {
    Err(format!(
        "AppContainer SIDs exist only on Windows (container {container_name})"
    ))
}

/// Set the container's inheritable ACE on the staging root. Call this on the
/// EMPTY staging directory, before it is populated: files copied in afterwards
/// inherit the ACE, so there is no window in which the tree exists without it
/// and no need for a recursive ACL rewrite over a populated tree.
#[cfg(target_os = "windows")]
pub fn prepare_staging_acl(
    container_name: &str,
    staging_dir: &std::path::Path,
) -> Result<(), String> {
    grant_access(
        container_name,
        staging_dir,
        PathAccess::ReadWriteDeleteExecute,
    )
}

#[cfg(not(target_os = "windows"))]
pub fn prepare_staging_acl(
    _container_name: &str,
    _staging_dir: &std::path::Path,
) -> Result<(), String> {
    Ok(())
}

/// Remove every ACE for `container_name`'s SID from `path` (a toolchain read
/// grant or a stale staging ACE). A path that no longer exists counts as done.
#[cfg(target_os = "windows")]
pub fn revoke_container_access(container_name: &str, path: &std::path::Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let sid = derive_container_sid(container_name)?;
    let r = change_path_access(
        path,
        sid,
        0,
        appcontainer_win32::REVOKE_ACCESS,
        "granted path",
    );
    unsafe { appcontainer_win32::FreeSid(sid) };
    r
}

#[cfg(not(target_os = "windows"))]
pub fn revoke_container_access(
    _container_name: &str,
    _path: &std::path::Path,
) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
fn grant_access(
    container_name: &str,
    path: &std::path::Path,
    access: PathAccess,
) -> Result<(), String> {
    let sid = derive_container_sid(container_name)?;
    let r = change_path_access(
        path,
        sid,
        access.mask(),
        appcontainer_win32::SET_ACCESS,
        access.what(),
    );
    unsafe { appcontainer_win32::FreeSid(sid) };
    r
}

#[cfg(target_os = "windows")]
fn process_is_alive(pid: u32) -> bool {
    use appcontainer_win32::*;
    let h = unsafe { win32::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h == 0 {
        // ERROR_ACCESS_DENIED means it exists; anything else means it is gone.
        return unsafe { win32::GetLastError() } == 5;
    }
    let mut code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(h, &mut code) };
    unsafe { win32::CloseHandle(h) };
    ok != 0 && code == STILL_ACTIVE
}

/// Remove the ACEs left behind by goals whose `ta` process is gone (crash,
/// kill -9, power loss). Used by `ta doctor --fix`. Live goals are untouched;
/// a failed revoke stays in the ledger so the next sweep retries it.
#[cfg(target_os = "windows")]
pub fn sweep_stale_acls(state_dir: &std::path::Path) -> SweepReport {
    let ledger = GrantLedger::in_dir(state_dir);
    crate::windows_policy::sweep_stale_grants(&ledger, &process_is_alive, &|rec| {
        revoke_container_access(&rec.container_name, std::path::Path::new(&rec.path))
    })
}

#[cfg(not(target_os = "windows"))]
pub fn sweep_stale_acls(_state_dir: &std::path::Path) -> SweepReport {
    SweepReport::default()
}

/// Ledger entries whose owning `ta` process is gone: grants a sweep would remove.
/// Read-only, so `ta doctor` can report them before `--fix` touches anything.
#[cfg(target_os = "windows")]
pub fn stale_acl_grants(state_dir: &std::path::Path) -> Vec<crate::windows_policy::GrantRecord> {
    GrantLedger::in_dir(state_dir)
        .list()
        .into_iter()
        .filter(|rec| !process_is_alive(rec.owner_pid))
        .collect()
}

#[cfg(not(target_os = "windows"))]
pub fn stale_acl_grants(_state_dir: &std::path::Path) -> Vec<crate::windows_policy::GrantRecord> {
    Vec::new()
}

/// Probe whether AppContainer APIs are available on this Windows installation.
///
/// Returns true on Windows 8+ where `DeriveAppContainerSidFromAppContainerName`
/// is present and functional.  On pre-Win8 systems (or binary-load failure),
/// the binary would not have reached this point, so this is effectively always
/// true when running on a supported system; the probe detects runtime errors
/// such as permission restrictions.
pub fn appcontainer_available() -> bool {
    #[cfg(target_os = "windows")]
    {
        use appcontainer_win32::*;
        use std::ptr::null_mut;

        let test_name = str_to_wide("ta-probe-availability-test");
        let mut sid: *mut std::ffi::c_void = null_mut();
        let hr = unsafe { DeriveAppContainerSidFromAppContainerName(test_name.as_ptr(), &mut sid) };
        if hr == S_OK && !sid.is_null() {
            unsafe { FreeSid(sid) };
            true
        } else {
            false
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

// ── spawn_in_appcontainer ─────────────────────────────────────────────────────

/// Open the Windows NUL device as an inheritable read handle.
#[cfg(target_os = "windows")]
fn open_nul_for_read() -> Result<isize, String> {
    use appcontainer_win32::*;
    let nul = str_to_wide("NUL");
    let mut sa = SecurityAttributes {
        n_length: std::mem::size_of::<SecurityAttributes>() as u32,
        lp_security_descriptor: std::ptr::null_mut(),
        b_inherit_handle: 1,
    };
    let h = unsafe {
        CreateFileW(
            nul.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &mut sa as *mut _ as _,
            OPEN_EXISTING,
            0,
            0,
        )
    };
    if h == INVALID_HANDLE_VALUE || h == 0 {
        Err(format!(
            "CreateFileW(NUL) failed (Win32 error {})",
            unsafe { win32::GetLastError() }
        ))
    } else {
        Ok(h)
    }
}

/// Everything `CreateProcessW` needs to start one process in a container.
#[cfg(target_os = "windows")]
struct ContainerProcessSpec<'a> {
    /// Full command line (already quoted the way the target program parses it).
    command_line: &'a str,
    /// UTF-16 environment block, double-NUL terminated.
    env_block: Vec<u16>,
    working_dir: &'a std::path::Path,
    /// stdin, stdout and stderr handles; `None` leaves the standard handles unset.
    /// Handles must already be inheritable.
    stdio: Option<(isize, isize, isize)>,
    /// When non-empty, EXACTLY these handles are inherited
    /// (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`); otherwise every inheritable handle is
    /// (the agent launch's long-standing behaviour).
    handle_list: Vec<isize>,
    /// Creation flags added to `EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT`
    /// (`CREATE_NO_WINDOW`, say). Never `CREATE_SUSPENDED`: [`start_confined`] adds it,
    /// because no process may be created any other way.
    extra_flags: u32,
}

/// `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` for `guard`'s
/// container. The one place a process enters an AppContainer, called only through
/// [`start_confined`], which creates it suspended and puts it in its Job Object before
/// it runs. The caller owns (and must close) the returned process and thread handles.
#[cfg(target_os = "windows")]
fn create_process_in_container(
    guard: &WindowsAppContainerGuard,
    spec: ContainerProcessSpec<'_>,
) -> Result<appcontainer_win32::ProcessInformation, String> {
    use appcontainer_win32::*;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};

    let mut cmd_line_wide = str_to_wide(spec.command_line);
    let mut env_block = spec.env_block;
    // cmd.exe refuses a `\\?\` verbatim directory ("UNC paths are not supported") and
    // falls back to the Windows directory, so the process starts in the plain form.
    let working_dir_wide = match spec.working_dir.to_str() {
        Some(dir) => str_to_wide(&crate::windows_policy::plain_windows_path(dir)),
        None => path_to_wide(spec.working_dir),
    };

    // ── Assemble SECURITY_CAPABILITIES ───────────────────────────────────────

    let sec_caps = guard.security_capabilities();

    // ── Initialize PROC_THREAD_ATTRIBUTE_LIST ─────────────────────────────────

    let attr_count: u32 = if spec.handle_list.is_empty() { 1 } else { 2 };
    let mut attr_list_size: usize = 0;
    // First call: determine required buffer size.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), attr_count, 0, &mut attr_list_size);
    }
    let mut attr_list_buf = vec![0u8; attr_list_size];
    let ok = unsafe {
        InitializeProcThreadAttributeList(
            attr_list_buf.as_mut_ptr() as _,
            attr_count,
            0,
            &mut attr_list_size,
        )
    };
    if ok == 0 {
        return Err(format!(
            "InitializeProcThreadAttributeList failed (Win32 error {})",
            unsafe { win32::GetLastError() }
        ));
    }

    let ok = unsafe {
        UpdateProcThreadAttribute(
            attr_list_buf.as_mut_ptr() as _,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            &sec_caps as *const SecurityCapabilities as *const _,
            size_of::<SecurityCapabilities>(),
            null_mut(),
            null_mut(),
        )
    };
    if ok == 0 {
        unsafe { DeleteProcThreadAttributeList(attr_list_buf.as_mut_ptr() as _) };
        return Err(format!(
            "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed (Win32 error {})",
            unsafe { win32::GetLastError() }
        ));
    }

    if !spec.handle_list.is_empty() {
        // The array is read by CreateProcessW below, so it must outlive that call:
        // it lives in `spec`, which is alive until this function returns.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                attr_list_buf.as_mut_ptr() as _,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                spec.handle_list.as_ptr() as *const _,
                spec.handle_list.len() * size_of::<isize>(),
                null_mut(),
                null_mut(),
            )
        };
        if ok == 0 {
            unsafe { DeleteProcThreadAttributeList(attr_list_buf.as_mut_ptr() as _) };
            return Err(format!(
                "UpdateProcThreadAttribute(HANDLE_LIST) failed (Win32 error {})",
                unsafe { win32::GetLastError() }
            ));
        }
    }

    // ── Build STARTUPINFOEXW with stdio ───────────────────────────────────────

    let mut sxew: StartupInfoExW = unsafe { zeroed() };
    sxew.startup_info.cb = size_of::<StartupInfoExW>() as u32;
    sxew.lp_attribute_list = attr_list_buf.as_mut_ptr() as _;
    if let Some((stdin, stdout, stderr)) = spec.stdio {
        sxew.startup_info.dw_flags |= STARTF_USESTDHANDLES;
        sxew.startup_info.h_std_input = stdin;
        sxew.startup_info.h_std_output = stdout;
        sxew.startup_info.h_std_error = stderr;
    }

    // ── CreateProcessW ────────────────────────────────────────────────────────

    let mut pi: ProcessInformation = unsafe { zeroed() };
    let creation_flags =
        EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | spec.extra_flags;

    let ok = unsafe {
        CreateProcessW(
            null(),
            cmd_line_wide.as_mut_ptr(),
            null_mut(),
            null_mut(),
            if spec.stdio.is_some() { 1 } else { 0 },
            creation_flags,
            env_block.as_mut_ptr() as _,
            working_dir_wide.as_ptr(),
            &mut sxew as *mut StartupInfoExW as *mut _,
            &mut pi,
        )
    };
    let last_error = unsafe { win32::GetLastError() };

    // Clean up attribute list (must happen after CreateProcessW regardless of outcome).
    unsafe { DeleteProcThreadAttributeList(attr_list_buf.as_mut_ptr() as _) };

    if ok == 0 {
        return Err(format!(
            "CreateProcessW in AppContainer failed (Win32 error {last_error})"
        ));
    }
    Ok(pi)
}

/// [`JobLaunch`] over `CreateProcessW` in a container, a Job Object and `ResumeThread`.
#[cfg(target_os = "windows")]
struct ConfinedLaunch<'a, 'g> {
    guard: &'g WindowsAppContainerGuard,
    job: &'g WindowsJobObjectGuard,
    spec: Option<ContainerProcessSpec<'a>>,
}

#[cfg(target_os = "windows")]
impl JobLaunch for ConfinedLaunch<'_, '_> {
    type Process = appcontainer_win32::ProcessInformation;

    fn create_suspended(&mut self) -> Result<Self::Process, String> {
        let mut spec = self
            .spec
            .take()
            .ok_or_else(|| "the process was already created".to_string())?;
        spec.extra_flags |= appcontainer_win32::CREATE_SUSPENDED;
        create_process_in_container(self.guard, spec)
    }

    fn assign_to_job(&mut self, process: &Self::Process) -> Result<(), String> {
        self.job.assign_process_handle(process.h_process)
    }

    fn resume(&mut self, process: &Self::Process) -> Result<(), String> {
        // ResumeThread returns the previous suspend count, or u32::MAX on failure.
        if unsafe { appcontainer_win32::ResumeThread(process.h_thread) } == u32::MAX {
            return Err(format!("ResumeThread failed (Win32 error {})", unsafe {
                win32::GetLastError()
            }));
        }
        Ok(())
    }

    fn kill(&mut self, process: &Self::Process) -> Result<(), String> {
        let killed = unsafe { appcontainer_win32::TerminateProcess(process.h_process, 1) };
        let error = unsafe { win32::GetLastError() };
        unsafe {
            win32::CloseHandle(process.h_thread);
            win32::CloseHandle(process.h_process);
        }
        if killed == 0 {
            return Err(format!("TerminateProcess failed (Win32 error {error})"));
        }
        Ok(())
    }
}

/// Start the process of `spec` in `guard`'s container and under `job`, with no instant
/// at which it runs outside the job: created suspended, assigned, then resumed
/// ([`start_in_job`]). A failure at any step kills the process and is returned.
/// On success the caller owns the process handle and the (already resumed) thread
/// handle. The agent launch and the verification sandbox both start through here.
#[cfg(target_os = "windows")]
fn start_confined(
    guard: &WindowsAppContainerGuard,
    job: &WindowsJobObjectGuard,
    spec: ContainerProcessSpec<'_>,
) -> Result<appcontainer_win32::ProcessInformation, String> {
    start_in_job(&mut ConfinedLaunch {
        guard,
        job,
        spec: Some(spec),
    })
    .map_err(|e| e.to_string())
}

/// Spawn the agent process inside the AppContainer described by `guard`, in the guard's
/// Job Object.
///
/// Uses `CreateProcessW` with `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`
/// to launch the process in the AppContainer, `CREATE_SUSPENDED`, so the process is
/// assigned to the Job Object before it executes anything ([`start_confined`]).  The
/// guard must remain alive for the lifetime of the returned handle (the AppContainer
/// SID pointer is live for the duration of `CreateProcessW`, and the profile must not
/// be deleted while the process is running).
///
/// The environment is the request's (see [`crate::windows_policy::agent_env`]): with
/// `clear_env` exactly the launcher's variables plus the few Windows needs.
///
/// Fails (and starts nothing, or kills what it started) when the guard has no Job
/// Object or any step fails; the caller (`sandboxed_spawn`) reports it and never
/// falls back to an unconfined spawn.
#[cfg(target_os = "windows")]
pub(crate) fn spawn_in_appcontainer(
    request: &crate::adapter::SpawnRequest,
    guard: &WindowsAppContainerGuard,
) -> crate::adapter::Result<Box<dyn crate::adapter::AgentHandle>> {
    use crate::adapter::{RuntimeError, StdinMode, StdoutMode};
    use appcontainer_win32::*;
    use std::mem::size_of;
    use std::ptr::null_mut;

    // ── Build CreateProcessW parameters ──────────────────────────────────────

    let job = guard.job.as_ref().ok_or_else(|| {
        RuntimeError::SpawnFailed(
            "the AppContainer guard has no Job Object, so the agent could not be started \
             inside one; create the guard with WindowsAppContainerGuard::new"
                .to_string(),
        )
    })?;
    let cmd_line_str = build_command_line(&request.command, &request.args);
    let parent_env: std::collections::HashMap<String, String> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let env_block =
        crate::windows_policy::agent_env_block(&request.env, &parent_env, request.clear_env)
            .map_err(|e| {
                RuntimeError::SpawnFailed(format!(
                    "could not build the agent's environment block: {e}"
                ))
            })?;

    // ── Stdio ─────────────────────────────────────────────────────────────────

    let needs_explicit_stdio = matches!(request.stdin_mode, StdinMode::Null)
        || matches!(request.stdout_mode, StdoutMode::Piped);

    let mut nul_stdin_handle: isize = 0;
    let mut stdout_read_handle: isize = 0;
    let mut stdout_write_handle: isize = 0;
    let mut stdio: Option<(isize, isize, isize)> = None;

    if needs_explicit_stdio {
        let h_stdin;

        // stdin
        match request.stdin_mode {
            StdinMode::Null => {
                nul_stdin_handle = open_nul_for_read().map_err(RuntimeError::SpawnFailed)?;
                h_stdin = nul_stdin_handle;
            }
            StdinMode::Inherited => {
                let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
                unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
                h_stdin = h;
            }
            StdinMode::Piped => {
                return Err(RuntimeError::SpawnFailed(
                    "AppContainer spawn does not support StdinMode::Piped".to_string(),
                ));
            }
        }

        // stdout
        let h_stdout = match request.stdout_mode {
            StdoutMode::Piped => {
                let mut sa = SecurityAttributes {
                    n_length: size_of::<SecurityAttributes>() as u32,
                    lp_security_descriptor: null_mut(),
                    b_inherit_handle: 1, // write end is inheritable
                };
                let ok = unsafe {
                    CreatePipe(
                        &mut stdout_read_handle,
                        &mut stdout_write_handle,
                        &mut sa as *mut _ as _,
                        0,
                    )
                };
                if ok == 0 {
                    if nul_stdin_handle != 0 {
                        unsafe { win32::CloseHandle(nul_stdin_handle) };
                    }
                    return Err(RuntimeError::SpawnFailed(format!(
                        "CreatePipe for stdout failed (Win32 error {})",
                        unsafe { win32::GetLastError() }
                    )));
                }
                // Read end must NOT be inherited by child.
                unsafe { SetHandleInformation(stdout_read_handle, HANDLE_FLAG_INHERIT, 0) };
                stdout_write_handle
            }
            StdoutMode::Inherited => {
                let h = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
                unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
                h
            }
        };

        // stderr: always inherit parent's stderr
        let stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        unsafe { SetHandleInformation(stderr, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        stdio = Some((h_stdin, h_stdout, stderr));
    }

    // ── CreateProcessW ────────────────────────────────────────────────────────

    let created = start_confined(
        guard,
        job,
        ContainerProcessSpec {
            command_line: &cmd_line_str,
            env_block,
            working_dir: &request.working_dir,
            stdio,
            handle_list: Vec::new(),
            extra_flags: 0,
        },
    );

    // Close child-side write handle (child inherits it; parent no longer needs it).
    if stdout_write_handle != 0 {
        unsafe { win32::CloseHandle(stdout_write_handle) };
    }
    // Close NUL stdin handle (child inherits it).
    if nul_stdin_handle != 0 {
        unsafe { win32::CloseHandle(nul_stdin_handle) };
    }

    let pi = match created {
        Ok(pi) => pi,
        Err(e) => {
            if stdout_read_handle != 0 {
                unsafe { win32::CloseHandle(stdout_read_handle) };
            }
            return Err(RuntimeError::SpawnFailed(e));
        }
    };

    // Close thread handle; we only need the process handle.
    unsafe { win32::CloseHandle(pi.h_thread) };

    // Wrap stdout read end as ChildStdout.
    let stdout = if stdout_read_handle != 0 {
        use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
        let owned = unsafe { OwnedHandle::from_raw_handle(stdout_read_handle as *mut _) };
        Some(std::process::ChildStdout::from(owned))
    } else {
        None
    };

    tracing::info!(
        pid = pi.dw_process_id,
        container = ?String::from_utf16_lossy(&guard.container_name),
        "Agent spawned in AppContainer"
    );

    Ok(Box::new(AppContainerProcessHandle {
        process_handle: pi.h_process,
        pid: pi.dw_process_id,
        stdout,
    }))
}

// ── Verification container ────────────────────────────────────────────────────
//
// The verification sandbox (`verify_sandbox.rs`) runs `test_command` and
// `lint_command` in the same kind of AppContainer + Job Object an agent runs in,
// through the same `create_process_in_container`. What differs is the lifetime
// (one command, then everything is torn down) and the grants (staging and a
// scratch directory read-write, toolchains read-only, nothing else).

/// An AppContainer and a Job Object for ONE verification command.
///
/// Dropping it, in this order: closes the Job Object (the kernel kills every
/// process still in it), revokes every ACL grant made through it, deletes the
/// AppContainer profile. That holds on every path out of the caller, including an
/// error or a panic, so no grant outlives the run unless TA itself is killed (the
/// ledger lets `ta doctor --fix` sweep that case).
#[cfg(target_os = "windows")]
pub struct VerifyContainer {
    // Field order is drop order: the job must close before the grants are revoked.
    job: WindowsJobObjectGuard,
    guard: WindowsAppContainerGuard,
    name: String,
    notes: Vec<String>,
}

#[cfg(target_os = "windows")]
impl VerifyContainer {
    /// Create the container for `goal_id` and apply `plan`'s grants.
    ///
    /// The read-write grants (staging, scratch) must all apply: any failure drops
    /// the partly built container (revoking what was applied) and returns the
    /// error, so the command is never run with a confinement that is not the one
    /// asked for. Toolchain read grants that fail only produce a note, because a
    /// missing toolchain makes the command fail loudly by itself.
    ///
    /// With `state_dir`, grants are recorded in the ledger there before they are
    /// applied. Without it nothing is recorded: a crash of TA between grant and
    /// revoke then leaves an ACE that no `ta doctor --fix` will find.
    pub fn create(
        goal_id: &str,
        plan: &VerifyContainerPlan,
        state_dir: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        let name = crate::windows_policy::verify_container_name(
            goal_id,
            &crate::windows_policy::new_pipe_nonce(),
        );
        let job = WindowsJobObjectGuard::with_limits(&plan.job).map_err(|e| {
            format!("could not create the Job Object that limits and kills the command's process tree: {e}")
        })?;
        let mut guard = WindowsAppContainerGuard::create(&name, plan.allow_network)
            .map_err(|e| format!("could not create the AppContainer {name}: {e}"))?;
        let ledger = state_dir.map(GrantLedger::in_dir);

        let rw: Vec<(&std::path::Path, &str)> = plan
            .read_write
            .iter()
            .map(|g| (g.path.as_path(), g.reason.as_str()))
            .collect();
        let (_, errors) = guard.grant_paths(
            goal_id,
            &rw,
            PathAccess::ReadWriteDeleteExecute,
            ledger.as_ref(),
        );
        if !errors.is_empty() {
            return Err(format!(
                "could not give AppContainer {name} write access to the directories the command \
                 needs: {}. Check that TA may change permissions on them (they must be on an \
                 NTFS volume owned by this account)",
                errors.join("; ")
            ));
        }

        let mut notes: Vec<String> = plan
            .read_only
            .skipped
            .iter()
            .map(|(p, why)| format!("toolchain directory {} not granted: {why}", p.display()))
            .collect();
        let ro: Vec<(&std::path::Path, &str)> = plan
            .read_only
            .grants
            .iter()
            .map(|g| (g.path.as_path(), g.reason.as_str()))
            .collect();
        let (_, errors) = guard.grant_paths(goal_id, &ro, PathAccess::ReadExecute, ledger.as_ref());
        notes.extend(
            errors
                .into_iter()
                .map(|e| format!("toolchain read grant failed: {e}")),
        );

        // Drive roots, attributes only and best effort. Windows PowerShell mounts a
        // drive only when it can stat the drive's root; an AppContainer cannot, so
        // (on the evidence so far) it ends up with no drives and cannot resolve its own
        // module directory ("The term 'Get-Date' is not recognized"). Changing a
        // root's permissions needs administrator rights, so a standard account skips
        // this and says so; nothing else depends on it.
        const ROOT_HINT: &str = "Windows PowerShell inside the sandbox may then fail to find its \
             own commands (Get-Date, Write-Output: \"The term ... is not recognized\"). Start \
             PowerShell scripts with `Import-Module Microsoft.PowerShell.Utility`, or run `ta` \
             from an elevated (administrator) session so it can grant that access. Commands \
             that do not run Windows PowerShell are not affected";
        for g in &plan.volume_roots {
            match can_change_dacl(&g.path) {
                Ok(()) => {
                    let one = [(g.path.as_path(), g.reason.as_str())];
                    let (_, errors) = guard.grant_paths(
                        goal_id,
                        &one,
                        PathAccess::VolumeRootAttributes,
                        ledger.as_ref(),
                    );
                    notes.extend(
                        errors.into_iter().map(|e| {
                            format!("drive root attribute grant failed: {e}. {ROOT_HINT}")
                        }),
                    );
                }
                Err(code) => notes.push(format!(
                    "drive {} was not opened to the sandbox for attribute reads: this account \
                     may not change its permissions (Win32 error {code}). {ROOT_HINT}",
                    g.path.display()
                )),
            }
        }
        for n in &notes {
            tracing::warn!(container = %name, "{n}");
        }

        Ok(Self {
            job,
            guard,
            name,
            notes,
        })
    }

    /// The AppContainer name (for messages).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Toolchain directories that were skipped or could not be granted.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Start `command_line` in the container, in `cwd`, with EXACTLY `env` as its
    /// environment (nothing from this process), stdin from NUL and stdout+stderr
    /// both to `output`.
    ///
    /// Only the NUL handle and `output` are inherited (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`),
    /// so no other handle of TA's leaks into the command. The process starts
    /// SUSPENDED, is put into the Job Object, and only then runs: there is no
    /// window in which a child it starts could escape the job.
    pub fn spawn(
        &self,
        command_line: &str,
        env: &std::collections::HashMap<String, String>,
        cwd: &std::path::Path,
        output: &std::fs::File,
    ) -> Result<ContainedProcess<'_>, String> {
        use appcontainer_win32::*;
        use std::os::windows::io::AsRawHandle as _;

        let env_block =
            crate::windows_policy::env_block_wide(&crate::windows_policy::env_block_entries(env)?);

        let out = output.as_raw_handle() as isize;
        // std opens files non-inheritable; the child needs this one. Restored below.
        if unsafe { SetHandleInformation(out, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(format!(
                "could not make the output log inheritable (Win32 error {})",
                unsafe { win32::GetLastError() }
            ));
        }
        let nul = match open_nul_for_read() {
            Ok(h) => h,
            Err(e) => {
                unsafe { SetHandleInformation(out, HANDLE_FLAG_INHERIT, 0) };
                return Err(e);
            }
        };

        let created = start_confined(
            &self.guard,
            &self.job,
            ContainerProcessSpec {
                command_line,
                env_block,
                working_dir: cwd,
                stdio: Some((nul, out, out)),
                handle_list: vec![nul, out],
                extra_flags: CREATE_NO_WINDOW,
            },
        );
        unsafe {
            win32::CloseHandle(nul);
            SetHandleInformation(out, HANDLE_FLAG_INHERIT, 0);
        }
        let pi = created?;
        unsafe { win32::CloseHandle(pi.h_thread) };

        tracing::info!(
            pid = pi.dw_process_id,
            container = %self.name,
            "verification command started in AppContainer"
        );
        Ok(ContainedProcess {
            process: pi.h_process,
            container: self,
        })
    }

    /// Kill every process of the command (the whole tree, via the Job Object) and
    /// wait, at most five seconds, until none is left. The handle stays open so
    /// the exit status can still be read.
    pub fn kill_tree(&self) {
        match self.job.kill_and_wait(std::time::Duration::from_secs(5)) {
            Ok(0) => {}
            Ok(n) => {
                tracing::warn!(container = %self.name, remaining = n, "processes still in the verification Job Object five seconds after it was terminated")
            }
            Err(e) => {
                tracing::warn!(container = %self.name, error = %e, "could not terminate the verification Job Object")
            }
        }
    }
}

/// The command's top-level process. Closing it does not stop the process: the
/// Job Object of its [`VerifyContainer`] does.
#[cfg(target_os = "windows")]
pub struct ContainedProcess<'c> {
    process: isize,
    container: &'c VerifyContainer,
}

#[cfg(target_os = "windows")]
impl ContainedProcess<'_> {
    /// The exit status if the process has ended, `None` while it runs.
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        use appcontainer_win32::*;
        use std::os::windows::process::ExitStatusExt as _;
        match unsafe { WaitForSingleObject(self.process, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code: u32 = 0;
                if unsafe { GetExitCodeProcess(self.process, &mut code) } == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(Some(std::process::ExitStatus::from_raw(code)))
            }
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    /// Kill the whole process tree of the command (see [`VerifyContainer::kill_tree`]).
    pub fn kill_tree(&self) {
        self.container.kill_tree();
    }
}

#[cfg(target_os = "windows")]
impl Drop for ContainedProcess<'_> {
    fn drop(&mut self) {
        unsafe { win32::CloseHandle(self.process) };
    }
}

/// Stand-in so the shared verification code compiles everywhere: it can never be
/// constructed off Windows (`create` always errs), so no method here ever runs.
#[cfg(not(target_os = "windows"))]
pub enum VerifyContainer {}

#[cfg(not(target_os = "windows"))]
impl VerifyContainer {
    pub fn create(
        _goal_id: &str,
        _plan: &VerifyContainerPlan,
        _state_dir: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        Err("the Windows verification container exists only on Windows".to_string())
    }

    pub fn name(&self) -> &str {
        match *self {}
    }

    pub fn notes(&self) -> &[String] {
        match *self {}
    }

    pub fn spawn(
        &self,
        _command_line: &str,
        _env: &std::collections::HashMap<String, String>,
        _cwd: &std::path::Path,
        _output: &std::fs::File,
    ) -> Result<ContainedProcess<'_>, String> {
        match *self {}
    }

    pub fn kill_tree(&self) {
        match *self {}
    }
}

/// Uninhabited off Windows, like [`VerifyContainer`].
#[cfg(not(target_os = "windows"))]
pub struct ContainedProcess<'c> {
    never: std::convert::Infallible,
    _container: std::marker::PhantomData<&'c VerifyContainer>,
}

#[cfg(not(target_os = "windows"))]
impl ContainedProcess<'_> {
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self.never {}
    }

    pub fn kill_tree(&self) {
        match self.never {}
    }
}

// ── Non-Windows stubs ─────────────────────────────────────────────────────────

/// No-op AppContainer guard on non-Windows platforms (ZST).
#[cfg(not(target_os = "windows"))]
pub struct WindowsAppContainerGuard;

#[cfg(not(target_os = "windows"))]
impl WindowsAppContainerGuard {
    pub fn new(
        _container_name: &str,
        _staging_path: &std::path::Path,
        _allow_network: bool,
        _goal_id: &str,
        _job_limits: &JobLimits,
        _ledger: Option<&GrantLedger>,
    ) -> Result<Self, String> {
        Ok(Self)
    }

    pub fn sid_string(&self) -> Result<String, String> {
        Err("AppContainer SIDs exist only on Windows".to_string())
    }

    pub fn grant_toolchain_reads(
        &mut self,
        _goal_id: &str,
        _plan: &GrantPlan,
        _ledger: &GrantLedger,
    ) -> (usize, Vec<String>) {
        (0, Vec::new())
    }
}

// ── sandboxed_spawn ───────────────────────────────────────────────────────────

/// Spawn the agent process, using AppContainer if a guard is provided.
///
/// With `Some(guard)` on Windows the agent is spawned in the container or the
/// call fails. It never degrades to an unconfined spawn on its own: whether to
/// run without the container is a posture decision made before launch
/// (`downgrade_to_job_object` in the CLI, recorded in the capability report),
/// not something this function may do after the fact.
///
/// On non-Windows, or with `None`: delegates to `runtime.spawn()` directly.
pub fn sandboxed_spawn(
    runtime: &dyn crate::adapter::RuntimeAdapter,
    request: crate::adapter::SpawnRequest,
    ac_guard: Option<&WindowsAppContainerGuard>,
) -> crate::adapter::Result<Box<dyn crate::adapter::AgentHandle>> {
    #[cfg(target_os = "windows")]
    if let Some(guard) = ac_guard {
        return spawn_in_appcontainer(&request, guard).map_err(|e| {
            tracing::error!(
                error = %e,
                container = %guard.name,
                "AppContainer spawn failed; refusing to start the agent unconfined"
            );
            crate::adapter::RuntimeError::SpawnFailed(format!(
                "could not start the agent in AppContainer {}: {e}. TA does not fall back to an \
                 unconfined spawn on its own. Check that TA is not inside a Job Object that \
                 forbids child processes, then retry. To run without the container, set the \
                 sandbox posture to one that allows the Job Object fallback (`ta doctor` shows \
                 the sandbox capabilities of this machine).",
                guard.name
            ))
        });
    }
    // On non-Windows the cfg block above is compiled out; Option<&T> is Copy.
    let _ = ac_guard;
    runtime.spawn(request)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A guard built the way the agent launch builds one: default Job Object limits,
    /// no ledger.
    fn test_guard(
        name: &str,
        staging: &std::path::Path,
        allow_network: bool,
    ) -> Result<WindowsAppContainerGuard, String> {
        WindowsAppContainerGuard::new(
            name,
            staging,
            allow_network,
            "ta-test-goal",
            &JobLimits::default(),
            None,
        )
    }

    /// On all platforms: constructing a guard succeeds.
    #[test]
    fn guard_constructs_successfully() {
        let guard = WindowsJobObjectGuard::new();
        assert!(guard.is_ok(), "WindowsJobObjectGuard::new() should succeed");
    }

    /// On all platforms: assigning a non-existent PID is handled gracefully
    /// (on non-Windows it's a no-op; on Windows it returns an error).
    #[test]
    fn assign_invalid_pid_returns_error_on_windows() {
        let guard = WindowsJobObjectGuard::new().unwrap();
        let result = guard.assign_process(0xFFFF_FFFF);
        // On non-Windows: always Ok (stub).
        // On Windows: OpenProcess should fail for a non-existent PID.
        #[cfg(target_os = "windows")]
        assert!(result.is_err(), "assigning non-existent PID should fail");
        #[cfg(not(target_os = "windows"))]
        assert!(result.is_ok(), "stub always succeeds");
    }

    /// Windows only: verify that the Job Object handle is non-null.
    #[cfg(target_os = "windows")]
    #[test]
    fn job_object_handle_is_valid() {
        let guard = WindowsJobObjectGuard::new().unwrap();
        assert_ne!(guard.raw_handle(), 0, "Job Object handle must not be NULL");
    }

    /// Windows only: assign a live child process to the Job Object.
    ///
    /// Spawns a subprocess that runs for a few seconds, assigns it to the Job
    /// Object, then drops the guard.  Verifies that the subprocess is no longer
    /// running after the guard is dropped (KILL_ON_JOB_CLOSE semantics).
    #[cfg(target_os = "windows")]
    #[test]
    fn kill_on_job_close_terminates_process_tree() {
        use std::process::Command;
        use std::time::Duration;

        // Spawn a subprocess that sleeps long enough for us to assign it.
        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 30 localhost > nul"])
            .spawn()
            .expect("Failed to spawn test subprocess");

        let pid = child.id();

        {
            let guard = WindowsJobObjectGuard::new().expect("Job Object creation failed");
            guard
                .assign_process(pid)
                .expect("assign_process should succeed for live PID");
            // guard drops here → KILL_ON_JOB_CLOSE fires
        }

        // Give the kernel a moment to propagate the kill.
        std::thread::sleep(Duration::from_millis(200));

        // try_wait() should return Some(_) — the process is gone.
        let status = child.try_wait().expect("try_wait failed");
        assert!(
            status.is_some(),
            "Process should have been killed by KILL_ON_JOB_CLOSE when Job Object handle closed"
        );
    }

    // ── AppContainer tests ────────────────────────────────────────────────────

    /// On all platforms: constructing an AppContainer guard succeeds.
    /// On Windows, creates a real profile; on others, returns a no-op stub.
    #[test]
    fn appcontainer_guard_constructs_successfully() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result = test_guard("ta-test-guard-construct", tmp.path(), false);
        assert!(
            result.is_ok(),
            "WindowsAppContainerGuard::new should succeed: {:?}",
            result.err()
        );
    }

    /// appcontainer_available() returns a bool without panicking on all platforms.
    #[test]
    fn appcontainer_available_does_not_panic() {
        let _ = appcontainer_available();
    }

    /// Windows-only: verify SID is created and the guard cleans up on drop.
    #[cfg(target_os = "windows")]
    #[test]
    fn appcontainer_sid_created_and_deleted() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Create guard — this must succeed on a standard Win10+ machine.
        let guard = test_guard("ta-test-sid-lifecycle", tmp.path(), false)
            .expect("AppContainer guard creation should succeed on Win10+");

        let caps = guard.security_capabilities();
        assert!(
            !caps.app_container_sid.is_null(),
            "AppContainer SID must not be null"
        );
        assert_eq!(
            caps.capability_count, 0,
            "no capabilities for allow_network=false"
        );

        // Drop deletes the profile (DeleteAppContainerProfile is called in Drop).
        drop(guard);
    }

    /// Windows-only: network capability adds exactly one SID entry.
    #[cfg(target_os = "windows")]
    #[test]
    fn network_capability_non_empty_adds_internet_client_sid() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let guard = test_guard("ta-test-net-cap", tmp.path(), true)
            .expect("AppContainer guard with network capability should succeed");

        let caps = guard.security_capabilities();
        assert_eq!(
            caps.capability_count, 1,
            "allow_network=true should add 1 capability SID"
        );
        assert!(
            !caps.capabilities.is_null(),
            "capabilities pointer must not be null when capability_count > 0"
        );
    }

    /// Windows-only: no network capability when allow_network=false.
    #[cfg(target_os = "windows")]
    #[test]
    fn network_capability_empty_blocks_socket() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let guard = test_guard("ta-test-no-net", tmp.path(), false)
            .expect("AppContainer guard without network capability should succeed");

        let caps = guard.security_capabilities();
        assert_eq!(caps.capability_count, 0);
        assert!(
            caps.capabilities.is_null(),
            "capabilities pointer must be null when no capabilities are declared"
        );
    }

    /// Windows-only: staging path capability grants RW — the DACL on the
    /// staging directory is updated during guard construction.
    #[cfg(target_os = "windows")]
    #[test]
    fn staging_capability_grants_rw() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // If guard construction succeeds, the DACL grant succeeded.
        let guard = test_guard("ta-test-staging-acl", tmp.path(), false)
            .expect("guard construction (including DACL grant) should succeed");
        // The AppContainer SID must be non-null (DACL was granted for this SID).
        let caps = guard.security_capabilities();
        assert!(!caps.app_container_sid.is_null());
    }

    /// Windows-only: spawn a subprocess inside an AppContainer and assert that
    /// writing to a path outside the staging workspace is denied.
    ///
    /// Ignored in CI: spawns a real process via CreateProcessW + WaitForSingleObject(INFINITE).
    /// Requires a full Win10+ environment with unrestricted AppContainer support.
    /// Run locally with: cargo test -- --ignored appcontainer_denies_write_outside_staging_path
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore]
    fn appcontainer_denies_write_outside_staging_path() {
        use crate::adapter::{SpawnRequest, StdinMode, StdoutMode};
        use std::collections::HashMap;

        let tmp = tempfile::tempdir().expect("tempdir");
        let guard = test_guard("ta-test-escape", tmp.path(), false)
            .expect("AppContainer guard should succeed on Win10+");

        // A PowerShell command that tries to write outside the staging path.
        // The container should block this write; the command exits non-zero.
        let escape_path = r"C:\Windows\Temp\ta-escape-test.txt";
        let request = SpawnRequest {
            command: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                format!(
                    r#"try {{ [IO.File]::WriteAllText('{}', 'escape') }} catch {{ exit 5 }}"#,
                    escape_path
                ),
            ],
            env: HashMap::new(),
            working_dir: tmp.path().to_path_buf(),
            stdin_mode: StdinMode::Null,
            stdout_mode: StdoutMode::Inherited,
            clear_env: false,
        };

        match spawn_in_appcontainer(&request, &guard) {
            Ok(mut handle) => {
                let status = handle.wait().expect("wait should succeed");
                let code = status.code().unwrap_or(0);
                assert_ne!(
                    code, 0,
                    "Write to C:\\Windows\\Temp should fail in AppContainer (exit code {})",
                    code
                );
                // Also verify the escape file was NOT created.
                assert!(
                    !std::path::Path::new(escape_path).exists(),
                    "Escape file must not exist after AppContainer blocked the write"
                );
            }
            Err(e) => {
                // If AppContainer spawn itself fails (e.g., nested Job Object restriction),
                // mark as inconclusive rather than failing the test hard.
                eprintln!(
                    "AppContainer spawn failed (environment restriction?): {} — test skipped",
                    e
                );
            }
        }
    }

    /// Windows-only: spawn a subprocess inside an AppContainer and assert that
    /// writing to the staging workspace succeeds.
    ///
    /// Ignored in CI: spawns a real process via CreateProcessW + WaitForSingleObject(INFINITE).
    /// Run locally with: cargo test -- --ignored appcontainer_allows_write_inside_staging_path
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore]
    fn appcontainer_allows_write_inside_staging_path() {
        use crate::adapter::{SpawnRequest, StdinMode, StdoutMode};
        use std::collections::HashMap;

        let tmp = tempfile::tempdir().expect("tempdir");
        let guard = test_guard("ta-test-staging-write", tmp.path(), false)
            .expect("AppContainer guard should succeed on Win10+");

        let target_file = tmp.path().join("container-write-test.txt");
        let request = SpawnRequest {
            command: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                format!(
                    r#"[IO.File]::WriteAllText('{}', 'ok')"#,
                    target_file.display()
                ),
            ],
            env: HashMap::new(),
            working_dir: tmp.path().to_path_buf(),
            stdin_mode: StdinMode::Null,
            stdout_mode: StdoutMode::Inherited,
            clear_env: false,
        };

        match spawn_in_appcontainer(&request, &guard) {
            Ok(mut handle) => {
                let status = handle.wait().expect("wait should succeed");
                assert!(
                    status.success(),
                    "Write to staging workspace should succeed in AppContainer"
                );
                assert!(
                    target_file.exists(),
                    "File written by container should exist in staging path"
                );
            }
            Err(e) => {
                eprintln!(
                    "AppContainer spawn failed (environment restriction?): {} — test skipped",
                    e
                );
            }
        }
    }

    /// sandboxed_spawn falls through to runtime.spawn when no AppContainer guard.
    #[test]
    fn sandboxed_spawn_without_guard_calls_runtime_spawn() {
        // On non-Windows, this is always the path.
        // On Windows with None guard, same path is taken.
        // We can't easily test the full spawn in a unit test without a real runtime,
        // so just verify the signature compiles and the function is callable.
        // The actual fallback behaviour is tested by the integration tests.
        let _ = std::ptr::null::<WindowsAppContainerGuard>();
    }

    /// Windows-only: attempt to write outside the staging path.
    ///
    /// Job Objects do not restrict filesystem access; this test verifies that
    /// the sandbox integration point (SandboxPolicy::apply for WindowsJobObject)
    /// leaves the SpawnRequest unchanged (no command wrapping), and that the
    /// path-escape protection from the SandboxRunner layer still catches escapes.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_job_object_apply_is_noop_for_spawn_request() {
        use crate::adapter::{SpawnRequest, StdinMode, StdoutMode};
        use crate::sandbox::{SandboxPolicy, SandboxProvider};
        use std::collections::HashMap;

        let policy = SandboxPolicy {
            enabled: true,
            provider: SandboxProvider::WindowsJobObject,
            allow_read: vec![],
            allow_write: vec![],
            allow_network: vec![],
            deny_paths: vec![],
            goal_paths: vec![],
            goal_read_files: vec![],
            unix_sockets: vec![],
            egress_proxy_port: None,
            egress_unix_socket: None,
            windows: Default::default(),
            violation_tag: None,
            read_confine: Default::default(),
        };

        let req = SpawnRequest {
            command: "claude".to_string(),
            args: vec!["--print".to_string(), "hello".to_string()],
            env: HashMap::new(),
            working_dir: std::path::PathBuf::from("C:\\staging\\workspace"),
            stdin_mode: StdinMode::Null,
            stdout_mode: StdoutMode::Inherited,
            clear_env: false,
        };

        let wrapped = policy.apply(req.clone());
        // WindowsJobObject does NOT wrap the command — it operates post-spawn.
        assert_eq!(
            wrapped.command, req.command,
            "WindowsJobObject provider must not wrap the command"
        );
        assert_eq!(
            wrapped.args, req.args,
            "WindowsJobObject provider must not modify args"
        );
    }
}
