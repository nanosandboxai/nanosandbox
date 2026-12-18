// WindowsPipe.cs — the Windows named-pipe endpoint (docs/protocol/protocol.md §2.1).
//
// On Windows an endpoint path (helper.sock, the --socket of
// `nanosb-runtime serve`, the path printed by nanosb-conformance) names a
// named pipe instead of a Unix socket. This file
//
// * maps an endpoint path to its pipe name (`pipeName`; pure, every OS),
// * decides the server identity check (`judgeServer`; pure, every OS), and
// * dials the pipe and runs the identity check before any byte is written
//   (`connect`; Windows only).

using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Globalization;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;

/// <summary>Windows named-pipe endpoints: pipe naming, dial and server identity check.</summary>
public static class WindowsPipe {
    /// <summary>The prefix of every endpoint pipe name.</summary>
    public const String PIPE_PREFIX = @"\\.\pipe\nanosb-";

    /// <summary>How long a dial waits while every pipe instance is busy.</summary>
    public const int CONNECT_TIMEOUT_MS = 5000;

    public const int ERROR_ACCESS_DENIED = 5;
    private const int ERROR_INSUFFICIENT_BUFFER = 122;
    private const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
    private const uint TOKEN_QUERY = 0x0008;
    private const int TOKEN_USER_CLASS = 1; // TOKEN_INFORMATION_CLASS::TokenUser
    private const int SE_KERNEL_OBJECT = 6;
    private const uint OWNER_SECURITY_INFORMATION = 0x00000001;

    // Pipe name (pure, every OS) ------------------------------------------

    /// <summary>
    /// The named pipe <c>\\.\pipe\nanosb-&lt;h&gt;</c> for an endpoint path:
    /// <c>&lt;h&gt;</c> is the first 16 hex characters of the SHA-256 of the
    /// UTF-8 normalised path. A relative path is resolved against the current
    /// directory.
    /// </summary>
    public static String pipeName(String path) {
        return pipeName(path, null);
    }

    /// <summary>
    /// As <see cref="pipeName(String)"/>; a relative path is resolved against
    /// <paramref name="cwd"/> (a Windows path) when it is given.
    /// </summary>
    public static String pipeName(String path, String? cwd) {
        byte[] digest = SHA256.HashData(Encoding.UTF8.GetBytes(normalize(path, cwd)));
        StringBuilder sb = new StringBuilder(PIPE_PREFIX);
        for (int i = 0; i < 8; i++) {
            sb.Append(digest[i].ToString("x2", CultureInfo.InvariantCulture));
        }
        return sb.ToString();
    }

    /// <summary>The pipe name without the <c>\\.\pipe\</c> prefix (what NamedPipe*Stream takes).</summary>
    public static String shortPipeName(String path) {
        return pipeName(path).Substring(@"\\.\pipe\".Length);
    }

    /// <summary>The string whose SHA-256 names the pipe (spec §2.1 steps 1–4).</summary>
    public static String normalize(String path, String? cwd) {
        String s = path;
        if (!isAbsolute(s)) {
            s = fullPath(s, cwd);
        }
        s = s.Replace('/', '\\');
        if (s.StartsWith(@"\\?\UNC\", StringComparison.Ordinal)) {
            s = @"\\" + s.Substring(@"\\?\UNC\".Length);
        } else if (s.StartsWith(@"\\?\", StringComparison.Ordinal)) {
            s = s.Substring(@"\\?\".Length);
        }
        return toLowerFull(s);
    }

    /// <summary>
    /// Spec §2.1 step 1: after reading <c>/</c> as <c>\</c>, a path is
    /// absolute when it starts with <c>\\</c> or with a drive letter, <c>:</c>
    /// and a separator.
    /// </summary>
    public static bool isAbsolute(String path) {
        String s = path.Replace('/', '\\');
        if (s.StartsWith(@"\\", StringComparison.Ordinal)) {
            return true;
        }
        return s.Length >= 3 && isAsciiLetter(s[0]) && s[1] == ':' && s[2] == '\\';
    }

    private static bool isAsciiLetter(char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
    }

    /// <summary>
    /// Resolve a relative path like GetFullPathNameW. On Windows without an
    /// explicit cwd this is <c>Path.GetFullPath</c>; otherwise it is emulated:
    /// <c>x</c> joins cwd, <c>\x</c> takes cwd's root, <c>C:x</c> joins cwd
    /// when cwd is on that drive (else <c>C:\x</c>), then <c>.</c>/<c>..</c>
    /// are collapsed.
    /// </summary>
    private static String fullPath(String path, String? cwd) {
        if (cwd == null && OperatingSystem.IsWindows()) {
            return Path.GetFullPath(path);
        }
        String baseDir = (cwd ?? Directory.GetCurrentDirectory()).Replace('/', '\\');
        String p = path.Replace('/', '\\');
        String root;
        String rest;
        String baseRoot = rootOf(baseDir);
        if (p.StartsWith("\\", StringComparison.Ordinal)) {
            root = baseRoot;
            rest = p;
        } else if (p.Length >= 2 && isAsciiLetter(p[0]) && p[1] == ':') {
            String drive = p.Substring(0, 2);
            if (baseRoot.Length >= 2 && String.Equals(baseRoot.Substring(0, 2), drive, StringComparison.OrdinalIgnoreCase)) {
                root = baseRoot;
                rest = baseDir.Substring(baseRoot.Length) + "\\" + p.Substring(2);
            } else {
                root = drive + "\\";
                rest = p.Substring(2);
            }
        } else {
            root = baseRoot;
            rest = baseDir.Substring(baseRoot.Length) + "\\" + p;
        }
        List<String> parts = new List<String>();
        foreach (String seg in rest.Split('\\')) {
            if (seg.Length == 0 || seg == ".") {
                continue;
            }
            if (seg == "..") {
                if (parts.Count > 0) {
                    parts.RemoveAt(parts.Count - 1);
                }
                continue;
            }
            parts.Add(seg);
        }
        String r = root.EndsWith("\\", StringComparison.Ordinal) ? root : root + "\\";
        return r + String.Join("\\", parts);
    }

    /// <summary>The root of a Windows path: <c>C:\</c>, <c>\\server\share\</c>, or <c>\</c>.</summary>
    private static String rootOf(String p) {
        if (p.StartsWith(@"\\", StringComparison.Ordinal)) {
            int i = p.IndexOf('\\', 2);
            if (i < 0) {
                return p + "\\";
            }
            int j = p.IndexOf('\\', i + 1);
            return j < 0 ? p + "\\" : p.Substring(0, j + 1);
        }
        if (p.Length >= 2 && isAsciiLetter(p[0]) && p[1] == ':') {
            return p.Substring(0, 2) + "\\";
        }
        return "\\";
    }

    // Unicode default full lowercase mapping (Rust str::to_lowercase) ---------

    /// <summary>
    /// Lowercase with the Unicode default full mapping, as Rust's
    /// <c>str::to_lowercase</c>: per-code-point simple mapping plus the two
    /// language-independent specials — U+0130 → U+0069 U+0307, and capital
    /// sigma → final ς at the end of a word (Final_Sigma). Unpaired surrogates
    /// become U+FFFD (Rust's lossy conversion).
    /// </summary>
    public static String toLowerFull(String s) {
        List<Rune> runes = new List<Rune>();
        foreach (Rune r in s.EnumerateRunes()) {
            runes.Add(r);
        }
        StringBuilder sb = new StringBuilder(s.Length + 4);
        for (int i = 0; i < runes.Count; i++) {
            int cp = runes[i].Value;
            if (cp == 0x0130) {
                sb.Append("i\u0307");
            } else if (cp == 0x03A3) {
                sb.Append(isFinalSigma(runes, i) ? '\u03C2' : '\u03C3');
            } else {
                sb.Append(Rune.ToLowerInvariant(runes[i]).ToString());
            }
        }
        return sb.ToString();
    }

    /// <summary>
    /// Final_Sigma: preceded by a cased character (skipping case-ignorable
    /// ones) and not followed by one (skipping case-ignorable ones).
    /// </summary>
    private static bool isFinalSigma(List<Rune> runes, int i) {
        bool before = false;
        for (int j = i - 1; j >= 0; j--) {
            if (isCaseIgnorable(runes[j].Value)) {
                continue;
            }
            before = isCased(runes[j].Value);
            break;
        }
        if (!before) {
            return false;
        }
        for (int j = i + 1; j < runes.Count; j++) {
            if (isCaseIgnorable(runes[j].Value)) {
                continue;
            }
            return !isCased(runes[j].Value);
        }
        return true;
    }

    /// <summary>
    /// Unicode Cased: Lu, Ll, Lt, plus Other_Lowercase / Other_Uppercase.
    /// </summary>
    public static bool isCased(int cp) {
        UnicodeCategory c = CharUnicodeInfo.GetUnicodeCategory(cp);
        if (c == UnicodeCategory.UppercaseLetter || c == UnicodeCategory.LowercaseLetter
            || c == UnicodeCategory.TitlecaseLetter) {
            return true;
        }
        return inRanges(cp, OTHER_CASED);
    }

    /// <summary>
    /// Unicode Case_Ignorable: Mn, Me, Cf, Lm, Sk, plus Word_Break MidLetter,
    /// MidNumLet and Single_Quote.
    /// </summary>
    public static bool isCaseIgnorable(int cp) {
        UnicodeCategory c = CharUnicodeInfo.GetUnicodeCategory(cp);
        if (c == UnicodeCategory.NonSpacingMark || c == UnicodeCategory.EnclosingMark
            || c == UnicodeCategory.Format || c == UnicodeCategory.ModifierLetter
            || c == UnicodeCategory.ModifierSymbol) {
            return true;
        }
        return Array.IndexOf(WORD_BREAK_IGNORABLE, cp) >= 0;
    }

    // Word_Break = MidLetter | MidNumLet | Single_Quote (Unicode 15).
    private static readonly int[] WORD_BREAK_IGNORABLE = {
        0x0027, 0x002E, 0x003A, 0x00B7, 0x0387, 0x055F, 0x05F4, 0x2018, 0x2019,
        0x2024, 0x2027, 0xFE13, 0xFE52, 0xFE55, 0xFF07, 0xFF0E, 0xFF1A,
    };

    // Other_Lowercase and Other_Uppercase (Unicode 15), inclusive ranges.
    private static readonly int[] OTHER_CASED = {
        0x00AA, 0x00AA, 0x00BA, 0x00BA, 0x02B0, 0x02B8, 0x02C0, 0x02C1,
        0x02E0, 0x02E4, 0x0345, 0x0345, 0x037A, 0x037A, 0x10FC, 0x10FC,
        0x1D2C, 0x1D6A, 0x1D78, 0x1D78, 0x1D9B, 0x1DBF, 0x2071, 0x2071,
        0x207F, 0x207F, 0x2090, 0x209C, 0x2160, 0x217F, 0x24B6, 0x24E9,
        0x2C7C, 0x2C7D, 0xA69C, 0xA69D, 0xA770, 0xA770, 0xA7F2, 0xA7F4,
        0xA7F8, 0xA7F9, 0xAB5C, 0xAB5F, 0xAB69, 0xAB69, 0x10780, 0x10780,
        0x10783, 0x10785, 0x10787, 0x107B0, 0x107B2, 0x107BA, 0x1E030, 0x1E06D,
        0x1F130, 0x1F149, 0x1F150, 0x1F169, 0x1F170, 0x1F189,
    };

    private static bool inRanges(int cp, int[] ranges) {
        for (int i = 0; i < ranges.Length; i += 2) {
            if (cp >= ranges[i] && cp <= ranges[i + 1]) {
                return true;
            }
        }
        return false;
    }

    // Server identity check: decision (pure, every OS) ----------------------

    /// <summary>
    /// The decision of the server identity check (spec §2.1), free of OS calls.
    /// SIDs are compared in their canonical string form (<c>S-1-5-…</c>).
    /// <list type="number">
    /// <item>The server token lookup succeeded (<paramref name="tokenError"/> is 0):
    /// accept iff <paramref name="serverUser"/> equals <paramref name="me"/>.</item>
    /// <item>It failed with ERROR_ACCESS_DENIED: accept iff the pipe owner
    /// (<paramref name="owner"/>) equals <paramref name="me"/>.</item>
    /// <item>Anything else, or a failing <paramref name="owner"/>, rejects.</item>
    /// </list>
    /// Rejection throws <see cref="UnauthorizedAccessException"/> naming <paramref name="pipe"/>.
    /// </summary>
    public static void judgeServer(String? me, String? serverUser, int tokenError, Func<String?> owner, String pipe) {
        if (String.IsNullOrEmpty(me)) {
            throw new UnauthorizedAccessException(
                "cannot verify the server of named pipe " + pipe + ": the current user's SID is unknown");
        }
        if (tokenError == 0) {
            if (!String.Equals(me, serverUser, StringComparison.OrdinalIgnoreCase)) {
                throw foreign(pipe);
            }
            return;
        }
        if (tokenError == ERROR_ACCESS_DENIED) {
            String? sid;
            try {
                sid = owner();
            } catch (Exception e) {
                throw new UnauthorizedAccessException(
                    "cannot verify the server of named pipe " + pipe + ": " + e.Message, e);
            }
            if (!String.Equals(me, sid, StringComparison.OrdinalIgnoreCase)) {
                throw foreign(pipe);
            }
            return;
        }
        throw new UnauthorizedAccessException(
            "cannot verify the server of named pipe " + pipe + ": "
            + new Win32Exception(tokenError).Message + " (error " + tokenError + ")");
    }

    private static UnauthorizedAccessException foreign(String pipe) {
        return new UnauthorizedAccessException("named pipe " + pipe + " is served by another user");
    }

    // Dial + identity check (Windows) ---------------------------------------

    /// <summary>
    /// Dial the named pipe of endpoint <paramref name="path"/> (spec §2.1).
    /// No file at the path → <see cref="System.Net.Sockets.SocketException"/>
    /// (AddressNotAvailable, as a missing Unix socket), without opening the
    /// pipe. Opens with identification-level impersonation and asynchronous
    /// (overlapped) I/O; waits up to 5 s while every instance is busy
    /// (<see cref="TimeoutException"/>). Verifies that the server runs as the
    /// current user before returning (else <see cref="UnauthorizedAccessException"/>).
    /// </summary>
    [SupportedOSPlatform("windows")]
    public static Stream connect(String path) {
        if (!File.Exists(path)) {
            throw new System.Net.Sockets.SocketException(
                (int) System.Net.Sockets.SocketError.AddressNotAvailable,
                "no endpoint at " + path + " (named-pipe endpoint file not found)");
        }
        String name = pipeName(path);
        NamedPipeClientStream pipe = new NamedPipeClientStream(
            ".",
            name.Substring(@"\\.\pipe\".Length),
            PipeDirection.InOut,
            PipeOptions.Asynchronous,
            TokenImpersonationLevel.Identification);
        try {
            pipe.Connect(CONNECT_TIMEOUT_MS);
            verifyServerUser(pipe.SafePipeHandle, name);
        } catch {
            pipe.Dispose();
            throw;
        }
        return pipe;
    }

    /// <summary>Steps 1–3 of the server identity check on a connected pipe handle.</summary>
    [SupportedOSPlatform("windows")]
    public static void verifyServerUser(SafeHandle pipeHandle, String pipe) {
        String? me;
        using (WindowsIdentity id = WindowsIdentity.GetCurrent()) {
            me = id.User?.Value;
        }
        String? server = null;
        int err = 0;
        try {
            server = serverTokenUser(pipeHandle);
        } catch (Win32Exception e) {
            err = e.NativeErrorCode == 0 ? -1 : e.NativeErrorCode;
        }
        judgeServer(me, server, err, () => pipeOwner(pipeHandle), pipe);
    }

    /// <summary>Step 1: the token user SID of the pipe's server process.</summary>
    [SupportedOSPlatform("windows")]
    private static String serverTokenUser(SafeHandle pipeHandle) {
        if (!GetNamedPipeServerProcessId(pipeHandle, out uint pid)) {
            throw new Win32Exception(Marshal.GetLastPInvokeError());
        }
        IntPtr process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (process == IntPtr.Zero) {
            throw new Win32Exception(Marshal.GetLastPInvokeError());
        }
        try {
            if (!OpenProcessToken(process, TOKEN_QUERY, out IntPtr token)) {
                throw new Win32Exception(Marshal.GetLastPInvokeError());
            }
            try {
                return tokenUser(token);
            } finally {
                CloseHandle(token);
            }
        } finally {
            CloseHandle(process);
        }
    }

    [SupportedOSPlatform("windows")]
    private static String tokenUser(IntPtr token) {
        GetTokenInformation(token, TOKEN_USER_CLASS, IntPtr.Zero, 0, out int needed);
        int first = Marshal.GetLastPInvokeError();
        if (needed <= 0) {
            throw new Win32Exception(first == 0 ? ERROR_INSUFFICIENT_BUFFER : first);
        }
        IntPtr buf = Marshal.AllocHGlobal(needed);
        try {
            if (!GetTokenInformation(token, TOKEN_USER_CLASS, buf, needed, out needed)) {
                throw new Win32Exception(Marshal.GetLastPInvokeError());
            }
            // TOKEN_USER { SID_AND_ATTRIBUTES User { PSID Sid; DWORD Attributes; } }
            IntPtr sid = Marshal.ReadIntPtr(buf);
            return new SecurityIdentifier(sid).Value;
        } finally {
            Marshal.FreeHGlobal(buf);
        }
    }

    /// <summary>Step 2: the owner SID of the pipe object.</summary>
    [SupportedOSPlatform("windows")]
    private static String pipeOwner(SafeHandle pipeHandle) {
        uint rc = GetSecurityInfo(pipeHandle, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION,
            out IntPtr owner, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, out IntPtr sd);
        if (rc != 0) {
            throw new Win32Exception((int) rc);
        }
        try {
            if (owner == IntPtr.Zero) {
                throw new Win32Exception(ERROR_ACCESS_DENIED, "the pipe has no owner");
            }
            return new SecurityIdentifier(owner).Value;
        } finally {
            if (sd != IntPtr.Zero) {
                LocalFree(sd);
            }
        }
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetNamedPipeServerProcessId(SafeHandle pipe, out uint serverProcessId);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint desiredAccess, [MarshalAs(UnmanagedType.Bool)] bool inheritHandle, uint processId);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(IntPtr handle);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr mem);

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool OpenProcessToken(IntPtr process, uint desiredAccess, out IntPtr token);

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetTokenInformation(IntPtr token, int infoClass, IntPtr info, int infoLength, out int returnLength);

    [DllImport("advapi32.dll")]
    private static extern uint GetSecurityInfo(SafeHandle handle, int objectType, uint securityInfo,
        out IntPtr owner, IntPtr group, IntPtr dacl, IntPtr sacl, out IntPtr securityDescriptor);
}
