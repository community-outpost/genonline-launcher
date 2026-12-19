// The legacy player (docs/REPLAYS.md) starts a legacy Generals Online client with the hook loaded
// into it and waits for the client to exit.
//
// legacy_player.exe <hook dll> <client exe> <retail folder> <documents folder> [client arguments]
//
// The player is 32-bit like the client, so Detours injects the hook directly. The client runs in
// a job that ends it when the player ends, so stopping the player stops the replay.

#include <windows.h>
#include <shellapi.h>
#include <string>
#include "detours.h"

namespace {

enum Exit : int {
    kUsage = 2,
    kDllPath = 3,
    kJob = 4,
    kStart = 5,
    kSandbox = 6,
};

// Whether `path` names an existing folder.
bool IsFolder(const wchar_t* path) {
    DWORD attributes = path[0] == 0 ? INVALID_FILE_ATTRIBUTES : GetFileAttributesW(path);
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
}

// One argument quoted the way CommandLineToArgvW reads it back.
std::wstring Quoted(const std::wstring& argument) {
    if (!argument.empty() && argument.find_first_of(L" \t\n\v\"") == std::wstring::npos) {
        return argument;
    }
    std::wstring quoted = L"\"";
    size_t backslashes = 0;
    for (wchar_t c : argument) {
        if (c == L'\\') {
            ++backslashes;
            continue;
        }
        quoted.append(c == L'"' ? backslashes * 2 + 1 : backslashes, L'\\');
        backslashes = 0;
        quoted.push_back(c);
    }
    quoted.append(backslashes * 2, L'\\');
    quoted.push_back(L'"');
    return quoted;
}

// Detours takes the hook path in the ANSI code page, so a path it cannot hold uses its short form.
bool AnsiPath(const wchar_t* path, std::string& ansi) {
    std::wstring wide = path;
    wchar_t shortened[MAX_PATH];
    DWORD size = GetShortPathNameW(path, shortened, MAX_PATH);
    BOOL lossy = FALSE;
    for (int attempt = 0; attempt < 2; ++attempt) {
        char buffer[MAX_PATH * 2];
        lossy = FALSE;
        int written = WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, wide.c_str(), -1, buffer,
                                          sizeof(buffer), nullptr, &lossy);
        if (written > 0 && !lossy) {
            ansi = buffer;
            return true;
        }
        if (size == 0 || size >= MAX_PATH) {
            return false;
        }
        wide = shortened;
    }
    return false;
}

}  // namespace

int WINAPI wWinMain(HINSTANCE, HINSTANCE, PWSTR, int) {
    int count = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &count);
    if (argv == nullptr || count < 5) {
        return kUsage;
    }
    // The hook refuses to load without the sandbox, which the loader reports in a message box:
    // a player without one starts nothing.
    if (!IsFolder(argv[3]) || !IsFolder(argv[4])) {
        return kSandbox;
    }
    std::string hook;
    if (!AnsiPath(argv[1], hook)) {
        return kDllPath;
    }
    SetEnvironmentVariableW(L"GO_LEGACY_RETAIL", argv[3]);
    SetEnvironmentVariableW(L"GO_LEGACY_DOCUMENTS", argv[4]);
    // The client starts in the retail folder, as an install there does: the loader finds the
    // retail DLLs it imports (binkw32.dll, mss32.dll) through the current folder.
    std::wstring command = Quoted(argv[2]);
    for (int index = 5; index < count; ++index) {
        command += L" " + Quoted(argv[index]);
    }

    HANDLE job = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits = {};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (job == nullptr ||
        !SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
        return kJob;
    }
    STARTUPINFOW startup = {};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION process = {};
    if (!DetourCreateProcessWithDllExW(argv[2], &command[0], nullptr, nullptr, FALSE,
                                       CREATE_SUSPENDED | CREATE_DEFAULT_ERROR_MODE, nullptr,
                                       argv[3], &startup,
                                       &process, hook.c_str(), nullptr)) {
        return kStart;
    }
    if (!AssignProcessToJobObject(job, process.hProcess)) {
        TerminateProcess(process.hProcess, kJob);
        return kJob;
    }
    ResumeThread(process.hThread);
    WaitForSingleObject(process.hProcess, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(process.hProcess, &code);
    return static_cast<int>(code);
}
