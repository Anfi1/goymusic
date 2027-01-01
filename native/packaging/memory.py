"""Measure private process memory for an isolated Windows Job Object tree."""

import argparse
import csv
import ctypes
from ctypes import wintypes
from pathlib import Path
import subprocess
import sys
import time


CREATE_SUSPENDED = 0x00000004
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000
JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9
JOB_OBJECT_BASIC_PROCESS_ID_LIST = 3
SYSTEM_PROCESS_INFORMATION = 5
STATUS_INFO_LENGTH_MISMATCH = 0xC0000004
STATUS_BUFFER_TOO_SMALL = 0xC0000023
ERROR_MORE_DATA = 234
ERROR_INSUFFICIENT_BUFFER = 122
WAIT_OBJECT_0 = 0
WAIT_TIMEOUT = 0x102
WAIT_FAILED = 0xFFFFFFFF

if sys.platform == "win32":
    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _ntdll = ctypes.WinDLL("ntdll", use_last_error=True)
else:
    _kernel32 = None
    _ntdll = None


class STARTUPINFOW(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("lpReserved", wintypes.LPWSTR),
        ("lpDesktop", wintypes.LPWSTR),
        ("lpTitle", wintypes.LPWSTR),
        ("dwX", wintypes.DWORD),
        ("dwY", wintypes.DWORD),
        ("dwXSize", wintypes.DWORD),
        ("dwYSize", wintypes.DWORD),
        ("dwXCountChars", wintypes.DWORD),
        ("dwYCountChars", wintypes.DWORD),
        ("dwFillAttribute", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("wShowWindow", wintypes.WORD),
        ("cbReserved2", wintypes.WORD),
        ("lpReserved2", ctypes.POINTER(ctypes.c_byte)),
        ("hStdInput", wintypes.HANDLE),
        ("hStdOutput", wintypes.HANDLE),
        ("hStdError", wintypes.HANDLE),
    ]


class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("hProcess", wintypes.HANDLE),
        ("hThread", wintypes.HANDLE),
        ("dwProcessId", wintypes.DWORD),
        ("dwThreadId", wintypes.DWORD),
    ]


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [(name, ctypes.c_ulonglong) for name in (
        "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
        "ReadTransferCount", "WriteTransferCount", "OtherTransferCount",
    )]


class JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_longlong),
        ("PerJobUserTimeLimit", ctypes.c_longlong),
        ("LimitFlags", wintypes.DWORD),
        ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t),
        ("ActiveProcessLimit", wintypes.DWORD),
        ("Affinity", ctypes.c_size_t),
        ("PriorityClass", wintypes.DWORD),
        ("SchedulingClass", wintypes.DWORD),
        ("Io", IO_COUNTERS),
        ("ProcessMemoryLimit", ctypes.c_size_t),
        ("JobMemoryLimit", ctypes.c_size_t),
        ("PeakProcessMemoryUsed", ctypes.c_size_t),
        ("PeakJobMemoryUsed", ctypes.c_size_t),
    ]


class UNICODE_STRING(ctypes.Structure):
    _fields_ = [
        ("Length", ctypes.c_ushort),
        ("MaximumLength", ctypes.c_ushort),
        ("Buffer", wintypes.LPWSTR),
    ]


class SYSTEM_PROCESS_INFORMATION_ENTRY(ctypes.Structure):
    # Prefix through PrivatePageCount; the variable-length thread array is not needed.
    _fields_ = [
        ("NextEntryOffset", wintypes.ULONG),
        ("NumberOfThreads", wintypes.ULONG),
        ("WorkingSetPrivateSize", ctypes.c_longlong),
        ("HardFaultCount", wintypes.ULONG),
        ("NumberOfThreadsHighWatermark", wintypes.ULONG),
        ("CycleTime", ctypes.c_ulonglong),
        ("CreateTime", ctypes.c_longlong),
        ("UserTime", ctypes.c_longlong),
        ("KernelTime", ctypes.c_longlong),
        ("ImageName", UNICODE_STRING),
        ("BasePriority", wintypes.LONG),
        ("UniqueProcessId", ctypes.c_size_t),
        ("InheritedFromUniqueProcessId", ctypes.c_size_t),
        ("HandleCount", wintypes.ULONG),
        ("SessionId", wintypes.ULONG),
        ("UniqueProcessKey", ctypes.c_size_t),
        ("PeakVirtualSize", ctypes.c_size_t),
        ("VirtualSize", ctypes.c_size_t),
        ("PageFaultCount", wintypes.ULONG),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivatePageCount", ctypes.c_size_t),
    ]


if sys.platform == "win32":
    _kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    _kernel32.CreateJobObjectW.restype = wintypes.HANDLE
    _kernel32.SetInformationJobObject.argtypes = [
        wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD,
    ]
    _kernel32.SetInformationJobObject.restype = wintypes.BOOL
    _kernel32.QueryInformationJobObject.argtypes = [
        wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD),
    ]
    _kernel32.QueryInformationJobObject.restype = wintypes.BOOL
    _kernel32.CreateProcessW.argtypes = [
        wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p, ctypes.c_void_p,
        wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p, wintypes.LPCWSTR,
        ctypes.POINTER(STARTUPINFOW), ctypes.POINTER(PROCESS_INFORMATION),
    ]
    _kernel32.CreateProcessW.restype = wintypes.BOOL
    _kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    _kernel32.AssignProcessToJobObject.restype = wintypes.BOOL
    _kernel32.ResumeThread.argtypes = [wintypes.HANDLE]
    _kernel32.ResumeThread.restype = wintypes.DWORD
    _kernel32.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    _kernel32.TerminateProcess.restype = wintypes.BOOL
    _kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    _kernel32.WaitForSingleObject.restype = wintypes.DWORD
    _kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    _kernel32.CloseHandle.restype = wintypes.BOOL
    _ntdll.NtQuerySystemInformation.argtypes = [
        ctypes.c_int, ctypes.c_void_p, wintypes.ULONG, ctypes.POINTER(wintypes.ULONG),
    ]
    _ntdll.NtQuerySystemInformation.restype = wintypes.LONG


def _raise_last_error(operation):
    raise ctypes.WinError(ctypes.get_last_error(), operation)


def _create_job():
    job = _kernel32.CreateJobObjectW(None, None)
    if not job:
        _raise_last_error("CreateJobObjectW")
    limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    limits.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not _kernel32.SetInformationJobObject(
        job, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, ctypes.byref(limits), ctypes.sizeof(limits)
    ):
        error = ctypes.get_last_error()
        _kernel32.CloseHandle(job)
        raise ctypes.WinError(error, "SetInformationJobObject(JobObjectExtendedLimitInformation)")
    return job


def _start_suspended(command):
    startup = STARTUPINFOW()
    startup.cb = ctypes.sizeof(startup)
    process = PROCESS_INFORMATION()
    command_line = ctypes.create_unicode_buffer(subprocess.list2cmdline(command))
    if not _kernel32.CreateProcessW(
        None, command_line, None, None, False, CREATE_SUSPENDED,
        None, None, ctypes.byref(startup), ctypes.byref(process),
    ):
        _raise_last_error("CreateProcessW")
    return process


def _job_process_ids(job):
    pointer_size = ctypes.sizeof(ctypes.c_size_t)
    capacity = 16
    for _ in range(12):
        # JOBOBJECT_BASIC_PROCESS_ID_LIST has two DWORDs followed by ULONG_PTR IDs.
        size = 8 + capacity * pointer_size
        buffer = ctypes.create_string_buffer(size)
        if _kernel32.QueryInformationJobObject(
            job, JOB_OBJECT_BASIC_PROCESS_ID_LIST, buffer, size, None
        ):
            count = wintypes.DWORD.from_buffer(buffer, 4).value
            if count > capacity:
                raise RuntimeError("QueryInformationJobObject returned an invalid process count")
            return [ctypes.c_size_t.from_buffer(buffer, 8 + index * pointer_size).value for index in range(count)]
        error = ctypes.get_last_error()
        if error not in (ERROR_MORE_DATA, ERROR_INSUFFICIENT_BUFFER):
            raise ctypes.WinError(error, "QueryInformationJobObject(JobObjectBasicProcessIdList)")
        assigned = wintypes.DWORD.from_buffer(buffer, 0).value
        capacity = max(capacity * 2, assigned * 2, 1)
    raise RuntimeError("Job Object process list did not stabilize after 12 queries")


def _private_memory_snapshot():
    size = 64 * 1024
    for _ in range(12):
        buffer = ctypes.create_string_buffer(size)
        used = wintypes.ULONG()
        status = _ntdll.NtQuerySystemInformation(
            SYSTEM_PROCESS_INFORMATION, buffer, size, ctypes.byref(used)
        )
        unsigned_status = status & 0xFFFFFFFF
        if unsigned_status in (STATUS_INFO_LENGTH_MISMATCH, STATUS_BUFFER_TOO_SMALL):
            size = max(size * 2, used.value)
            continue
        if status != 0:
            raise RuntimeError(
                f"NtQuerySystemInformation(SystemProcessInformation) failed: NTSTATUS 0x{unsigned_status:08x}"
            )
        length = used.value or size
        entries = {}
        offset = 0
        entry_size = ctypes.sizeof(SYSTEM_PROCESS_INFORMATION_ENTRY)
        while True:
            if offset + entry_size > length:
                raise RuntimeError("SystemProcessInformation returned a truncated process entry")
            entry = SYSTEM_PROCESS_INFORMATION_ENTRY.from_buffer(buffer, offset)
            entries[entry.UniqueProcessId] = (entry.WorkingSetPrivateSize, entry.PrivatePageCount)
            if not entry.NextEntryOffset:
                break
            next_offset = offset + entry.NextEntryOffset
            if next_offset <= offset or next_offset + entry_size > length:
                raise RuntimeError("SystemProcessInformation returned an invalid process entry offset")
            offset = next_offset
        return entries
    raise RuntimeError("SystemProcessInformation buffer did not stabilize after 12 queries")


def _ensure_root_running(process):
    result = _kernel32.WaitForSingleObject(process, 0)
    if result == WAIT_OBJECT_0:
        raise RuntimeError("The root process exited before the measurement window ended")
    if result == WAIT_FAILED:
        _raise_last_error("WaitForSingleObject(root)")
    if result != WAIT_TIMEOUT:
        raise RuntimeError(f"WaitForSingleObject(root) returned unexpected status 0x{result:08x}")


def _wait_until(deadline):
    remaining = deadline - time.monotonic()
    if remaining > 0:
        time.sleep(remaining)


def measure(command, seconds, output):
    output.parent.mkdir(parents=True, exist_ok=True)
    job = None
    process = None
    thread = None
    with output.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["elapsed_ms", "pid", "private_working_set_bytes", "private_bytes"])
        try:
            job = _create_job()
            information = _start_suspended(command)
            process = information.hProcess
            thread = information.hThread
            root_pid = information.dwProcessId
            if not _kernel32.AssignProcessToJobObject(job, process):
                _raise_last_error("AssignProcessToJobObject")
            if _kernel32.ResumeThread(thread) == 0xFFFFFFFF:
                _raise_last_error("ResumeThread")
            _kernel32.CloseHandle(thread)
            thread = None

            started = time.monotonic()
            for sample in range(seconds):
                _wait_until(started + sample)
                elapsed_ms = max(0, int((time.monotonic() - started) * 1000))
                _ensure_root_running(process)
                pids = _job_process_ids(job)
                snapshot = _private_memory_snapshot()
                _ensure_root_running(process)
                if root_pid not in pids or root_pid not in snapshot:
                    raise RuntimeError("The live root process is missing from the Job Object or memory snapshot")
                for pid in sorted(pids):
                    # A child can exit between the Job query and the memory snapshot.
                    # Its missing row is distinct from a read error, which aborts the run.
                    if pid in snapshot:
                        private_working_set, private_bytes = snapshot[pid]
                        writer.writerow([elapsed_ms, pid, private_working_set, private_bytes])
                stream.flush()
            _wait_until(started + seconds)
            _ensure_root_running(process)
        finally:
            if thread is not None:
                _kernel32.CloseHandle(thread)
            if process is not None:
                # This handle cannot name a recycled PID if assignment failed.
                _kernel32.TerminateProcess(process, 1)
            if job is not None:
                # No other handle is shared; KILL_ON_JOB_CLOSE terminates the whole owned tree.
                _kernel32.CloseHandle(job)
            if process is not None:
                _kernel32.WaitForSingleObject(process, 5000)
                _kernel32.CloseHandle(process)


def _positive_seconds(value):
    seconds = int(value)
    if seconds <= 0:
        raise argparse.ArgumentTypeError("must be a positive integer")
    return seconds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path, help="CSV output path")
    parser.add_argument("--seconds", type=_positive_seconds, default=90, help="measurement window in seconds")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="-- executable and its arguments")
    args = parser.parse_args()
    command = args.command[1:] if args.command and args.command[0] == "--" else args.command
    if not command:
        parser.error("an executable is required after --")
    if sys.platform != "win32":
        parser.error("this measurement harness requires Windows")
    measure(command, args.seconds, args.output)


if __name__ == "__main__":
    main()
