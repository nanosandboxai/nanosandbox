// Run a command line as a local user without a password, from SYSTEM.
// Uses an MSV1_0 S4U logon (the mechanism Task Scheduler uses for
// "do not store password" tasks), then CreateProcessAsUser with either the
// limited (UAC-filtered, medium integrity) or the elevated token.
// Loaded by vm-exec.sh through PowerShell Add-Type; requires SeTcbPrivilege.
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class S4URunner
{
    [StructLayout(LayoutKind.Sequential)] struct LSA_STRING { public ushort Length, MaximumLength; public IntPtr Buffer; }
    [StructLayout(LayoutKind.Sequential)] struct UNICODE_STRING { public ushort Length, MaximumLength; public IntPtr Buffer; }
    [StructLayout(LayoutKind.Sequential)] struct TOKEN_SOURCE { [MarshalAs(UnmanagedType.ByValArray, SizeConst = 8)] public byte[] Name; public long Id; }
    [StructLayout(LayoutKind.Sequential)] struct QUOTA_LIMITS { public IntPtr a, b, c, d, e; public long f; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct STARTUPINFO { public int cb; public string lpReserved, lpDesktop, lpTitle; public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags; public short wShowWindow, cbReserved2; public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError; }
    [StructLayout(LayoutKind.Sequential)] struct PROCESS_INFORMATION { public IntPtr hProcess, hThread; public int dwProcessId, dwThreadId; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct PROFILEINFO { public int dwSize, dwFlags; public string lpUserName, lpProfilePath, lpDefaultPath, lpServerName, lpPolicyPath; public IntPtr hProfile; }

    [DllImport("secur32.dll")] static extern int LsaRegisterLogonProcess(ref LSA_STRING name, out IntPtr handle, out ulong mode);
    [DllImport("secur32.dll")] static extern int LsaLookupAuthenticationPackage(IntPtr h, ref LSA_STRING name, out uint pkg);
    [DllImport("secur32.dll")] static extern int LsaLogonUser(IntPtr h, ref LSA_STRING origin, int logonType, uint pkg, IntPtr auth, int authLen, IntPtr groups, ref TOKEN_SOURCE src, out IntPtr profile, out int profileLen, out long logonId, out IntPtr token, out QUOTA_LIMITS quotas, out int subStatus);
    [DllImport("secur32.dll")] static extern int LsaFreeReturnBuffer(IntPtr b);
    [DllImport("secur32.dll")] static extern int LsaDeregisterLogonProcess(IntPtr h);
    [DllImport("advapi32.dll")] static extern int LsaNtStatusToWinError(int status);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool GetTokenInformation(IntPtr t, int cls, IntPtr info, int len, out int ret);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool DuplicateTokenEx(IntPtr t, uint access, IntPtr sa, int imp, int type, out IntPtr dup);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool CreateProcessAsUser(IntPtr t, string app, StringBuilder cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string cwd, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
    [DllImport("userenv.dll", SetLastError = true)] static extern bool CreateEnvironmentBlock(out IntPtr env, IntPtr t, bool inherit);
    [DllImport("userenv.dll", SetLastError = true)] static extern bool DestroyEnvironmentBlock(IntPtr env);
    [DllImport("userenv.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool LoadUserProfile(IntPtr t, ref PROFILEINFO p);
    [DllImport("userenv.dll", SetLastError = true)] static extern bool UnloadUserProfile(IntPtr t, IntPtr p);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool CreateRestrictedToken(IntPtr t, uint flags, int disableCount, SID_AND_ATTRIBUTES[] disable, int delCount, IntPtr del, int restrictCount, IntPtr restrict, out IntPtr newToken);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool SetTokenInformation(IntPtr t, int cls, IntPtr info, int len);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ConvertStringSidToSid(string s, out IntPtr sid);
    [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateWindowStation(string name, uint flags, uint access, IntPtr sa);
    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateDesktop(string name, IntPtr dev, IntPtr dm, uint flags, uint access, IntPtr sa);
    [DllImport("user32.dll", SetLastError = true)] static extern IntPtr GetProcessWindowStation();
    [DllImport("user32.dll", SetLastError = true)] static extern bool SetProcessWindowStation(IntPtr h);
    [DllImport("user32.dll")] static extern bool CloseWindowStation(IntPtr h);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr h);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool InitializeSecurityDescriptor(IntPtr sd, uint rev);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool SetSecurityDescriptorDacl(IntPtr sd, bool present, IntPtr dacl, bool defaulted);
    [StructLayout(LayoutKind.Sequential)] struct SECURITY_ATTRIBUTES { public int nLength; public IntPtr lpSecurityDescriptor; public int bInheritHandle; }

    // A throwaway window station + desktop the target token can open. The
    // service window station is only reachable through Administrators, which
    // the limited token has as deny-only (child would die with 0xC0000142).
    // NULL DACL: acceptable on the single-purpose test VM, objects live for one run.
    static string PrivateDesktop(out IntPtr ws, out IntPtr desk)
    {
        var sd = Marshal.AllocHGlobal(64);
        var sa = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES)));
        try
        {
            if (!InitializeSecurityDescriptor(sd, 1) || !SetSecurityDescriptorDacl(sd, true, IntPtr.Zero, false)) throw new Win32Exception();
            Marshal.StructureToPtr(new SECURITY_ATTRIBUTES { nLength = Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES)), lpSecurityDescriptor = sd }, sa, false);
            string wsName = "nanosb-" + Guid.NewGuid().ToString("N").Substring(0, 12);
            ws = CreateWindowStation(wsName, 0, 0x037F, sa);
            if (ws == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateWindowStation");
            IntPtr old = GetProcessWindowStation();
            if (!SetProcessWindowStation(ws)) throw new Win32Exception(Marshal.GetLastWin32Error(), "SetProcessWindowStation");
            try
            {
                desk = CreateDesktop("default", IntPtr.Zero, IntPtr.Zero, 0, 0x01FF, sa);
                if (desk == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateDesktop");
            }
            finally { SetProcessWindowStation(old); }
            return wsName + "\\default";
        }
        finally { Marshal.FreeHGlobal(sa); Marshal.FreeHGlobal(sd); }
    }

    [StructLayout(LayoutKind.Sequential)] struct SID_AND_ATTRIBUTES { public IntPtr Sid; public uint Attributes; }
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ConvertSidToStringSid(IntPtr sid, out IntPtr str);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ConvertStringSecurityDescriptorToSecurityDescriptor(string sddl, uint rev, out IntPtr sd, out uint size);
    [DllImport("advapi32.dll", SetLastError = true)] static extern bool GetSecurityDescriptorDacl(IntPtr sd, out bool present, out IntPtr dacl, out bool defaulted);

    // Owner and default DACL of the restricted token point at the user (and
    // SYSTEM) instead of Administrators, which is deny-only in that token; else
    // the child cannot open its own process/thread objects (0xC0000142).
    static void OwnByUser(IntPtr t)
    {
        int len;
        GetTokenInformation(t, 1 /*TokenUser*/, IntPtr.Zero, 0, out len);
        var tu = Marshal.AllocHGlobal(len);
        try
        {
            if (!GetTokenInformation(t, 1, tu, len, out len)) throw new Win32Exception(Marshal.GetLastWin32Error(), "TokenUser");
            IntPtr userSid = Marshal.ReadIntPtr(tu);
            var owner = Marshal.AllocHGlobal(IntPtr.Size);
            try
            {
                Marshal.WriteIntPtr(owner, userSid);
                if (!SetTokenInformation(t, 4 /*TokenOwner*/, owner, IntPtr.Size)) throw new Win32Exception(Marshal.GetLastWin32Error(), "SetTokenInformation(Owner)");
            }
            finally { Marshal.FreeHGlobal(owner); }
            IntPtr strSid; ConvertSidToStringSid(userSid, out strSid);
            string sidText = Marshal.PtrToStringUni(strSid); LocalFree(strSid);
            IntPtr sd; uint size;
            if (!ConvertStringSecurityDescriptorToSecurityDescriptor("D:(A;;GA;;;" + sidText + ")(A;;GA;;;SY)", 1, out sd, out size))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SDDL");
            try
            {
                bool present, defaulted; IntPtr dacl;
                GetSecurityDescriptorDacl(sd, out present, out dacl, out defaulted);
                var dd = Marshal.AllocHGlobal(IntPtr.Size);
                try
                {
                    Marshal.WriteIntPtr(dd, dacl);
                    if (!SetTokenInformation(t, 6 /*TokenDefaultDacl*/, dd, IntPtr.Size)) throw new Win32Exception(Marshal.GetLastWin32Error(), "SetTokenInformation(DefaultDacl)");
                }
                finally { Marshal.FreeHGlobal(dd); }
            }
            finally { LocalFree(sd); }
        }
        finally { Marshal.FreeHGlobal(tu); }
    }
    [DllImport("kernel32.dll", SetLastError = true)] static extern uint WaitForSingleObject(IntPtr h, uint ms);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool GetExitCodeProcess(IntPtr h, out uint code);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool TerminateProcess(IntPtr h, uint code);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);

    const int TokenElevationType = 18, TokenLinkedToken = 19, TokenIntegrityLevel = 25;
    const uint DISABLE_MAX_PRIVILEGE = 0x1, LUA_TOKEN = 0x4, SE_GROUP_INTEGRITY = 0x20;

    // What UAC does to an administrator's token: Administrators deny-only,
    // privileges stripped, Medium integrity.
    static IntPtr Limit(IntPtr t)
    {
        IntPtr admins, medium;
        if (!ConvertStringSidToSid("S-1-5-32-544", out admins)) throw new Win32Exception();
        if (!ConvertStringSidToSid("S-1-16-8192", out medium)) throw new Win32Exception();
        try
        {
            IntPtr r;
            var disable = new[] { new SID_AND_ATTRIBUTES { Sid = admins, Attributes = 0 } };
            if (!CreateRestrictedToken(t, DISABLE_MAX_PRIVILEGE | LUA_TOKEN, 1, disable, 0, IntPtr.Zero, 0, IntPtr.Zero, out r))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateRestrictedToken");
            int sz = Marshal.SizeOf(typeof(SID_AND_ATTRIBUTES));
            var label = Marshal.AllocHGlobal(sz);
            try
            {
                Marshal.StructureToPtr(new SID_AND_ATTRIBUTES { Sid = medium, Attributes = SE_GROUP_INTEGRITY }, label, false);
                if (!SetTokenInformation(r, TokenIntegrityLevel, label, sz + 12))
                    throw new Win32Exception(Marshal.GetLastWin32Error(), "SetTokenInformation(IntegrityLevel)");
            }
            finally { Marshal.FreeHGlobal(label); }
            OwnByUser(r);
            return r;
        }
        finally { LocalFree(admins); LocalFree(medium); }
    }
    const int Batch = 4;
    const uint MAXIMUM_ALLOWED = 0x02000000;
    const uint CREATE_NO_WINDOW = 0x08000000, CREATE_UNICODE_ENVIRONMENT = 0x00000400;

    static LSA_STRING Lsa(string s)
    {
        var b = Encoding.ASCII.GetBytes(s);
        var p = Marshal.AllocHGlobal(b.Length + 1);
        Marshal.Copy(b, 0, p, b.Length); Marshal.WriteByte(p, b.Length, 0);
        return new LSA_STRING { Length = (ushort)b.Length, MaximumLength = (ushort)(b.Length + 1), Buffer = p };
    }

    static void Check(int status, string what)
    {
        if (status != 0) throw new Win32Exception(LsaNtStatusToWinError(status), what);
    }

    static IntPtr S4ULogon(string user)
    {
        var procName = Lsa("nanosb-s4u");
        IntPtr lsa; ulong mode;
        Check(LsaRegisterLogonProcess(ref procName, out lsa, out mode), "LsaRegisterLogonProcess");
        try
        {
            var pkgName = Lsa("MICROSOFT_AUTHENTICATION_PACKAGE_V1_0");
            uint pkg;
            Check(LsaLookupAuthenticationPackage(lsa, ref pkgName, out pkg), "LsaLookupAuthenticationPackage");

            // MSV1_0_S4U_LOGON { MessageType=12; Flags; UNICODE_STRING UPN; UNICODE_STRING Domain } + strings
            var upn = Encoding.Unicode.GetBytes(user);
            var dom = Encoding.Unicode.GetBytes(Environment.MachineName);
            int hdr = 8 + 2 * Marshal.SizeOf(typeof(UNICODE_STRING));
            int len = hdr + upn.Length + dom.Length;
            var buf = Marshal.AllocHGlobal(len);
            Marshal.WriteInt32(buf, 0, 12); Marshal.WriteInt32(buf, 4, 0);
            var upnPtr = IntPtr.Add(buf, hdr); var domPtr = IntPtr.Add(upnPtr, upn.Length);
            Marshal.Copy(upn, 0, upnPtr, upn.Length); Marshal.Copy(dom, 0, domPtr, dom.Length);
            Marshal.StructureToPtr(new UNICODE_STRING { Length = (ushort)upn.Length, MaximumLength = (ushort)upn.Length, Buffer = upnPtr }, IntPtr.Add(buf, 8), false);
            Marshal.StructureToPtr(new UNICODE_STRING { Length = (ushort)dom.Length, MaximumLength = (ushort)dom.Length, Buffer = domPtr }, IntPtr.Add(buf, 8 + Marshal.SizeOf(typeof(UNICODE_STRING))), false);

            var origin = Lsa("nanosb");
            var src = new TOKEN_SOURCE { Name = Encoding.ASCII.GetBytes("nanosb\0\0") };
            IntPtr profile, token; int profileLen, sub; long logonId; QUOTA_LIMITS q;
            int st = LsaLogonUser(lsa, ref origin, Batch, pkg, buf, len, IntPtr.Zero, ref src, out profile, out profileLen, out logonId, out token, out q, out sub);
            Marshal.FreeHGlobal(buf);
            if (profile != IntPtr.Zero) LsaFreeReturnBuffer(profile);
            if (st != 0) throw new Win32Exception(LsaNtStatusToWinError(st), "LsaLogonUser (substatus 0x" + sub.ToString("X") + ")");
            return token;
        }
        finally { LsaDeregisterLogonProcess(lsa); }
    }

    static int ElevationType(IntPtr t)
    {
        var p = Marshal.AllocHGlobal(4); int r;
        try { if (!GetTokenInformation(t, TokenElevationType, p, 4, out r)) throw new Win32Exception(); return Marshal.ReadInt32(p); }
        finally { Marshal.FreeHGlobal(p); }
    }

    static IntPtr Linked(IntPtr t)
    {
        var p = Marshal.AllocHGlobal(IntPtr.Size); int r;
        try { if (!GetTokenInformation(t, TokenLinkedToken, p, IntPtr.Size, out r)) throw new Win32Exception(); return Marshal.ReadIntPtr(p); }
        finally { Marshal.FreeHGlobal(p); }
    }

    /// Runs `commandLine` as `user` (elevated or limited token) and returns its exit code.
    /// Returns -1 on timeout (the process is terminated).
    public static int Run(string user, bool elevated, string commandLine, string cwd, int timeoutMs)
    {
        IntPtr logon = S4ULogon(user);
        IntPtr chosen = logon;
        // ElevationType: 1 = default (no split), 2 = full, 3 = limited.
        int et = ElevationType(logon);
        if (elevated && et == 3) chosen = Linked(logon);
        else if (!elevated && et == 2) chosen = Linked(logon);
        else if (!elevated && et == 1) chosen = Limit(logon);   // unsplit admin token (S4U)
        IntPtr primary;
        if (!DuplicateTokenEx(chosen, MAXIMUM_ALLOWED, IntPtr.Zero, 2, 1, out primary)) throw new Win32Exception(Marshal.GetLastWin32Error(), "DuplicateTokenEx");

        var prof = new PROFILEINFO { dwSize = Marshal.SizeOf(typeof(PROFILEINFO)), dwFlags = 1, lpUserName = user };
        bool profLoaded = LoadUserProfile(primary, ref prof);
        IntPtr env;
        if (!CreateEnvironmentBlock(out env, primary, false)) throw new Win32Exception(Marshal.GetLastWin32Error(), "CreateEnvironmentBlock");
        IntPtr ws, desk;
        string desktop = PrivateDesktop(out ws, out desk);
        var si = new STARTUPINFO { cb = Marshal.SizeOf(typeof(STARTUPINFO)), lpDesktop = desktop };
        PROCESS_INFORMATION pi;
        bool ok = CreateProcessAsUser(primary, null, new StringBuilder(commandLine), IntPtr.Zero, IntPtr.Zero, false,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, env, cwd, ref si, out pi);
        int err = Marshal.GetLastWin32Error();
        DestroyEnvironmentBlock(env);
        if (!ok) throw new Win32Exception(err, "CreateProcessAsUser");
        try
        {
            if (WaitForSingleObject(pi.hProcess, (uint)timeoutMs) != 0) { TerminateProcess(pi.hProcess, 1); return -1; }
            uint code; GetExitCodeProcess(pi.hProcess, out code);
            return (int)code;
        }
        finally
        {
            CloseHandle(pi.hThread); CloseHandle(pi.hProcess);
            CloseDesktop(desk); CloseWindowStation(ws);
            if (profLoaded) UnloadUserProfile(primary, prof.hProfile);
            CloseHandle(primary);
            if (chosen != logon) CloseHandle(chosen);
            CloseHandle(logon);
        }
    }
}
