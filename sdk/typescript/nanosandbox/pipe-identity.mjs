// pipe-identity.mjs — embedded copy of scripts/sdk/pipe-identity.ps1, the
// Windows named-pipe server identity checker (docs/protocol/protocol.md
// section 2.1). winpipe.mjs writes it to a temp .ps1 and runs it with Windows
// PowerShell. Kept byte-identical to the script (modulo CRLF) by
// tests/winpipe.test.mjs; regenerate it rather than editing by hand.
// Backticks (PowerShell's escape character) are spliced in as ${"`"}.

export const PIPE_IDENTITY_PS1 = String.raw`# pipe-identity.ps1 - the Windows named-pipe server identity check
# (docs/protocol/protocol.md section 2.1, steps 1-3) for SDK runtimes that
# cannot call Win32 on their own pipe handle (Node.js, Java/Kotlin).
#
# The SDK first opens a pin connection (no data, kept open), then asks this
# checker about the pipe name once. The checker opens its own connection (identification-level
# impersonation, no data), applies the reference check to it, and closes it.
# While the pin is open the pipe object cannot be replaced, so the answer
# holds for every connection to that name until the pin ends (protocol.md 2.1).
#
# Protocol (stdin/stdout, UTF-8, one line each):
#   -> "ready"                       once, after start-up
#   <- \\.\pipe\nanosb-<16 hex>      a pipe name to check
#   -> "ok" | "deny <reason>"        one answer per name
# The process exits when stdin closes.
#
# Run with: powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File pipe-identity.ps1
# An embedded copy ships with the TypeScript SDK (nanosandbox/pipe-identity.mjs)
# and the Java SDK (nanosandbox/pipe-identity.ps1); keep them in sync.
$ErrorActionPreference = 'Stop'

Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;

public static class NanosbPipeIdentity {
    const uint GENERIC_READ = 0x80000000, GENERIC_WRITE = 0x40000000;
    const uint OPEN_EXISTING = 3;
    const uint SECURITY_SQOS_PRESENT = 0x00100000, SECURITY_IDENTIFICATION = 0x00010000;
    const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000, TOKEN_QUERY = 0x0008;
    const int ERROR_ACCESS_DENIED = 5, ERROR_PIPE_BUSY = 231;
    const int SE_KERNEL_OBJECT = 6;
    const uint OWNER_SECURITY_INFORMATION = 1;
    const int TokenUser = 1;

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool WaitNamedPipeW(string name, uint timeoutMs);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetNamedPipeServerProcessId(SafeFileHandle pipe, out uint pid);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")]
    static extern IntPtr LocalFree(IntPtr p);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool GetTokenInformation(IntPtr token, int cls, IntPtr buf, int len, out int needed);
    [DllImport("advapi32.dll")]
    static extern uint GetSecurityInfo(SafeFileHandle h, int type, uint info, out IntPtr owner,
        IntPtr group, IntPtr dacl, IntPtr sacl, out IntPtr sd);

    static string Err(int code) { return new Win32Exception(code).Message + " (" + code + ")"; }

    public static string Check(string pipe) {
        if (!pipe.StartsWith(@"\\.\pipe\nanosb-", StringComparison.Ordinal)) {
            return "deny not a nanosandbox pipe name: " + pipe;
        }
        SafeFileHandle h = null;
        DateTime deadline = DateTime.UtcNow.AddSeconds(5);
        while (true) {
            h = CreateFileW(pipe, GENERIC_READ | GENERIC_WRITE, 0, IntPtr.Zero, OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, IntPtr.Zero);
            if (!h.IsInvalid) break;
            int e = Marshal.GetLastWin32Error();
            if (e != ERROR_PIPE_BUSY) return "deny cannot open " + pipe + ": " + Err(e);
            int left = (int)(deadline - DateTime.UtcNow).TotalMilliseconds;
            if (left <= 0) return "deny all instances of " + pipe + " stayed busy";
            WaitNamedPipeW(pipe, (uint)left);
        }
        using (h) {
            SecurityIdentifier me = WindowsIdentity.GetCurrent().User;
            int code;
            SecurityIdentifier server = ServerUser(h, out code);
            if (server != null) {
                return server.Equals(me) ? "ok"
                    : "deny named pipe " + pipe + " is served by another user (" + server.Value + ")";
            }
            if (code != ERROR_ACCESS_DENIED) {
                return "deny cannot verify the server of named pipe " + pipe + ": " + Err(code);
            }
            IntPtr owner, sd;
            uint rc = GetSecurityInfo(h, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, out owner,
                IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, out sd);
            if (rc != 0) return "deny cannot verify the server of named pipe " + pipe + ": " + Err((int)rc);
            try {
                if (owner == IntPtr.Zero) return "deny named pipe " + pipe + " has no owner";
                SecurityIdentifier o = new SecurityIdentifier(owner);
                return o.Equals(me) ? "ok"
                    : "deny named pipe " + pipe + " is served by another user (owner " + o.Value + ")";
            } finally {
                LocalFree(sd);
            }
        }
    }

    // Token user of the server process; null with the Win32 error in ${"`"}code${"`"}.
    static SecurityIdentifier ServerUser(SafeFileHandle h, out int code) {
        uint pid;
        if (!GetNamedPipeServerProcessId(h, out pid)) { code = Marshal.GetLastWin32Error(); return null; }
        IntPtr proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (proc == IntPtr.Zero) { code = Marshal.GetLastWin32Error(); return null; }
        try {
            IntPtr token;
            if (!OpenProcessToken(proc, TOKEN_QUERY, out token)) { code = Marshal.GetLastWin32Error(); return null; }
            try {
                int len;
                GetTokenInformation(token, TokenUser, IntPtr.Zero, 0, out len);
                if (len <= 0) { code = Marshal.GetLastWin32Error(); return null; }
                IntPtr buf = Marshal.AllocHGlobal(len);
                try {
                    if (!GetTokenInformation(token, TokenUser, buf, len, out len)) {
                        code = Marshal.GetLastWin32Error(); return null;
                    }
                    code = 0;
                    return new SecurityIdentifier(Marshal.ReadIntPtr(buf));
                } finally {
                    Marshal.FreeHGlobal(buf);
                }
            } finally {
                CloseHandle(token);
            }
        } finally {
            CloseHandle(proc);
        }
    }
}
'@

$utf8 = New-Object System.Text.UTF8Encoding($false)
$stdin = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), $utf8)
$stdout = New-Object System.IO.StreamWriter([Console]::OpenStandardOutput(), $utf8)
$stdout.AutoFlush = $true
$stdout.WriteLine('ready')
while ($true) {
  $line = $stdin.ReadLine()
  if ($null -eq $line) { break }
  $name = $line.Trim()
  if ($name.Length -eq 0) { continue }
  try {
    $answer = [NanosbPipeIdentity]::Check($name)
  } catch {
    $answer = 'deny ' + $_.Exception.Message
  }
  $stdout.WriteLine(($answer -replace "[${"`"}r${"`"}n]+", ' '))
}
exit 0
`;
