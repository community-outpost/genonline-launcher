// The hook of the legacy player (docs/REPLAYS.md) keeps a legacy Generals Online client on the
// retail game folder and on a sandbox Documents folder.
//
// SetCurrentDirectory to the client's own folder goes to the retail folder instead. Paths below
// <retail>\Maps and <retail>\GeneralsOnlineGameData go to the client's folder, where the build's
// archive keeps them. The Documents folder of SHGetSpecialFolderPath, SHGetFolderPath and
// SHGetKnownFolderPath is the sandbox folder.
//
// The player sets GO_LEGACY_RETAIL and GO_LEGACY_DOCUMENTS, and without them the hook refuses to
// load, so the client never runs outside the sandbox.
//
// Retail Zero Hour 1.04 has no -replay switch. In the Steam game.dat, and only there, the hook
// reads -replay <name> from the command line itself and starts that replay the way the replay
// menu does, with TheRecorder->playbackFile, between two frames once the game runs.

#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>
#include <knownfolders.h>
#include <stdio.h>
#include <string>
#include "detours.h"

namespace {

std::wstring g_retail;
std::wstring g_documents;
std::wstring g_client;

const wchar_t* const kClientFolders[] = {L"Maps", L"GeneralsOnlineGameData"};

// The retail intro videos, which a retail replay start skips as if they were deleted, should a
// start without -quickstart play them.
const wchar_t* const kIntroMovies[] = {L"EA_LOGO.BIK", L"EA_LOGO640.BIK", L"sizzle_review.bik",
                                       L"sizzle_review640.bik"};
bool g_skipIntro = false;
// When the hook was loaded, for the times in the log.
DWORD g_loaded = 0;

auto Real_SetCurrentDirectoryA = SetCurrentDirectoryA;
auto Real_SetCurrentDirectoryW = SetCurrentDirectoryW;
auto Real_SHGetSpecialFolderPathA = SHGetSpecialFolderPathA;
auto Real_SHGetSpecialFolderPathW = SHGetSpecialFolderPathW;
auto Real_SHGetFolderPathA = SHGetFolderPathA;
auto Real_SHGetFolderPathW = SHGetFolderPathW;
auto Real_SHGetKnownFolderPath = SHGetKnownFolderPath;
auto Real_CreateFileA = CreateFileA;
auto Real_CreateFileW = CreateFileW;
auto Real_GetFileAttributesA = GetFileAttributesA;
auto Real_GetFileAttributesW = GetFileAttributesW;
auto Real_GetFileAttributesExA = GetFileAttributesExA;
auto Real_GetFileAttributesExW = GetFileAttributesExW;
auto Real_FindFirstFileA = FindFirstFileA;
auto Real_FindFirstFileW = FindFirstFileW;
auto Real_FindFirstFileExA = FindFirstFileExA;
auto Real_FindFirstFileExW = FindFirstFileExW;
auto Real_SHGetSpecialFolderLocation = SHGetSpecialFolderLocation;
auto Real_PeekMessageA = PeekMessageA;

std::wstring Widen(LPCSTR text) {
    int size = MultiByteToWideChar(CP_ACP, 0, text, -1, nullptr, 0);
    if (size <= 1) {
        return std::wstring();
    }
    std::wstring wide(size - 1, L'\0');
    MultiByteToWideChar(CP_ACP, 0, text, -1, &wide[0], size);
    return wide;
}

std::string Narrow(const std::wstring& text) {
    int size = WideCharToMultiByte(CP_ACP, 0, text.c_str(), -1, nullptr, 0, nullptr, nullptr);
    if (size <= 1) {
        return std::string();
    }
    std::string narrow(size - 1, '\0');
    WideCharToMultiByte(CP_ACP, 0, text.c_str(), -1, &narrow[0], size, nullptr, nullptr);
    return narrow;
}

std::wstring WithoutTrailingSlash(std::wstring path) {
    while (path.size() > 3 && (path.back() == L'\\' || path.back() == L'/')) {
        path.pop_back();
    }
    return path;
}

std::wstring FullPath(LPCWSTR path) {
    DWORD size = GetFullPathNameW(path, 0, nullptr, nullptr);
    if (size == 0) {
        return std::wstring();
    }
    std::wstring full(size, L'\0');
    size = GetFullPathNameW(path, size, &full[0], nullptr);
    full.resize(size);
    return WithoutTrailingSlash(full);
}

bool StartsWithFolder(const std::wstring& path, const std::wstring& folder) {
    int length = static_cast<int>(folder.size());
    return path.size() >= folder.size() &&
           CompareStringOrdinal(path.c_str(), length, folder.c_str(), length, TRUE) == CSTR_EQUAL &&
           (path.size() == folder.size() || path[folder.size()] == L'\\');
}

bool SameFolder(const std::wstring& a, const std::wstring& b) {
    return a.size() == b.size() && StartsWithFolder(a, b);
}

// The client's own copy of a path below one of the client folders of the retail folder.
bool Redirected(LPCWSTR path, std::wstring& to) {
    if (path == nullptr) {
        return false;
    }
    std::wstring full = FullPath(path);
    size_t slash = full.find_last_of(L'\\');
    const wchar_t* file = full.c_str() + (slash == std::wstring::npos ? 0 : slash + 1);
    for (const wchar_t* movie : kIntroMovies) {
        if (g_skipIntro && _wcsicmp(file, movie) == 0) {
            to = g_documents + L"\\skipped intro\\" + file;
            return true;
        }
    }
    for (const wchar_t* name : kClientFolders) {
        if (StartsWithFolder(full, g_retail + L"\\" + name)) {
            to = g_client + full.substr(g_retail.size());
            return true;
        }
    }
    return false;
}

// The narrow form of the redirected path, or the path itself when it is not redirected.
LPCSTR RedirectedA(LPCSTR path, std::string& storage) {
    std::wstring to;
    if (path == nullptr || !Redirected(Widen(path).c_str(), to)) {
        return path;
    }
    storage = Narrow(to);
    return storage.c_str();
}

LPCWSTR RedirectedW(LPCWSTR path, std::wstring& storage) {
    return Redirected(path, storage) ? storage.c_str() : path;
}

bool IsDocuments(int csidl) {
    return (csidl & ~CSIDL_FLAG_MASK) == CSIDL_PERSONAL;
}

BOOL WINAPI Hook_SetCurrentDirectoryW(LPCWSTR path) {
    if (path != nullptr && SameFolder(FullPath(path), g_client)) {
        return Real_SetCurrentDirectoryW(g_retail.c_str());
    }
    return Real_SetCurrentDirectoryW(path);
}

BOOL WINAPI Hook_SetCurrentDirectoryA(LPCSTR path) {
    if (path != nullptr && SameFolder(FullPath(Widen(path).c_str()), g_client)) {
        return Real_SetCurrentDirectoryW(g_retail.c_str());
    }
    return Real_SetCurrentDirectoryA(path);
}

BOOL WINAPI Hook_SHGetSpecialFolderPathW(HWND window, LPWSTR path, int csidl, BOOL create) {
    if (!IsDocuments(csidl)) {
        return Real_SHGetSpecialFolderPathW(window, path, csidl, create);
    }
    return path != nullptr && wcscpy_s(path, MAX_PATH, g_documents.c_str()) == 0;
}

BOOL WINAPI Hook_SHGetSpecialFolderPathA(HWND window, LPSTR path, int csidl, BOOL create) {
    if (!IsDocuments(csidl)) {
        return Real_SHGetSpecialFolderPathA(window, path, csidl, create);
    }
    return path != nullptr && strcpy_s(path, MAX_PATH, Narrow(g_documents).c_str()) == 0;
}

HRESULT WINAPI Hook_SHGetFolderPathW(HWND window, int csidl, HANDLE token, DWORD flags, LPWSTR path) {
    if (!IsDocuments(csidl)) {
        return Real_SHGetFolderPathW(window, csidl, token, flags, path);
    }
    return path != nullptr && wcscpy_s(path, MAX_PATH, g_documents.c_str()) == 0 ? S_OK : E_FAIL;
}

HRESULT WINAPI Hook_SHGetFolderPathA(HWND window, int csidl, HANDLE token, DWORD flags, LPSTR path) {
    if (!IsDocuments(csidl)) {
        return Real_SHGetFolderPathA(window, csidl, token, flags, path);
    }
    return path != nullptr && strcpy_s(path, MAX_PATH, Narrow(g_documents).c_str()) == 0 ? S_OK : E_FAIL;
}

HRESULT WINAPI Hook_SHGetSpecialFolderLocation(HWND window, int csidl, PIDLIST_ABSOLUTE* list) {
    if (!IsDocuments(csidl)) {
        return Real_SHGetSpecialFolderLocation(window, csidl, list);
    }
    if (list == nullptr) {
        return E_INVALIDARG;
    }
    *list = ILCreateFromPathW(g_documents.c_str());
    return *list != nullptr ? S_OK : E_FAIL;
}

HRESULT WINAPI Hook_SHGetKnownFolderPath(REFKNOWNFOLDERID id, DWORD flags, HANDLE token, PWSTR* path) {
    if (!IsEqualGUID(id, FOLDERID_Documents)) {
        return Real_SHGetKnownFolderPath(id, flags, token, path);
    }
    if (path == nullptr) {
        return E_INVALIDARG;
    }
    size_t bytes = (g_documents.size() + 1) * sizeof(wchar_t);
    *path = static_cast<PWSTR>(CoTaskMemAlloc(bytes));
    if (*path == nullptr) {
        return E_OUTOFMEMORY;
    }
    memcpy(*path, g_documents.c_str(), bytes);
    return S_OK;
}

HANDLE WINAPI Hook_CreateFileW(LPCWSTR name, DWORD access, DWORD share, LPSECURITY_ATTRIBUTES security,
                               DWORD disposition, DWORD flags, HANDLE templ) {
    std::wstring storage;
    return Real_CreateFileW(RedirectedW(name, storage), access, share, security, disposition, flags, templ);
}

HANDLE WINAPI Hook_CreateFileA(LPCSTR name, DWORD access, DWORD share, LPSECURITY_ATTRIBUTES security,
                               DWORD disposition, DWORD flags, HANDLE templ) {
    std::string storage;
    return Real_CreateFileA(RedirectedA(name, storage), access, share, security, disposition, flags, templ);
}

DWORD WINAPI Hook_GetFileAttributesW(LPCWSTR name) {
    std::wstring storage;
    return Real_GetFileAttributesW(RedirectedW(name, storage));
}

DWORD WINAPI Hook_GetFileAttributesA(LPCSTR name) {
    std::string storage;
    return Real_GetFileAttributesA(RedirectedA(name, storage));
}

BOOL WINAPI Hook_GetFileAttributesExW(LPCWSTR name, GET_FILEEX_INFO_LEVELS level, LPVOID data) {
    std::wstring storage;
    return Real_GetFileAttributesExW(RedirectedW(name, storage), level, data);
}

BOOL WINAPI Hook_GetFileAttributesExA(LPCSTR name, GET_FILEEX_INFO_LEVELS level, LPVOID data) {
    std::string storage;
    return Real_GetFileAttributesExA(RedirectedA(name, storage), level, data);
}

HANDLE WINAPI Hook_FindFirstFileW(LPCWSTR name, LPWIN32_FIND_DATAW data) {
    std::wstring storage;
    return Real_FindFirstFileW(RedirectedW(name, storage), data);
}

HANDLE WINAPI Hook_FindFirstFileA(LPCSTR name, LPWIN32_FIND_DATAA data) {
    std::string storage;
    return Real_FindFirstFileA(RedirectedA(name, storage), data);
}

HANDLE WINAPI Hook_FindFirstFileExW(LPCWSTR name, FINDEX_INFO_LEVELS level, LPVOID data,
                                    FINDEX_SEARCH_OPS search, LPVOID filter, DWORD flags) {
    std::wstring storage;
    return Real_FindFirstFileExW(RedirectedW(name, storage), level, data, search, filter, flags);
}

HANDLE WINAPI Hook_FindFirstFileExA(LPCSTR name, FINDEX_INFO_LEVELS level, LPVOID data,
                                    FINDEX_SEARCH_OPS search, LPVOID filter, DWORD flags) {
    std::string storage;
    return Real_FindFirstFileExA(RedirectedA(name, storage), level, data, search, filter, flags);
}

// The replay start of the retail Steam game.dat. Every address comes from that one file
// (docs/REPLAYS.md), and the hook checks the code at each before it uses any of them.
namespace retail {

constexpr DWORD kTimeDateStamp = 0x4230C05B;
// RecorderClass* TheRecorder.
constexpr uintptr_t kTheRecorder = 0x00A2B9F4;
// Bool RecorderClass::playbackFile(AsciiString), which the replay menu's loadReplay calls.
constexpr uintptr_t kPlaybackFile = 0x0048CDB0;
// GameLogic::update calling TheRecorder->update() through vtable slot 4.
constexpr uintptr_t kRecorderUpdateCall = 0x004A6D7B;
constexpr int kUpdateSlot = 4;
// GameLogic* TheGameLogic and its game mode, which playbackFile reads at kPlaybackModeRead.
constexpr uintptr_t kTheGameLogic = 0x00A2BBEC;
constexpr uintptr_t kGameModeOffset = 0x94;
constexpr uintptr_t kPlaybackModeRead = 0x0048CDDC;
// GameLogic::update reads TheGameInfo, which only a running game has, in every mode but the shell
// (the shell map) and none (the menu without it, -quickstart), so the replay starts in one of
// those, as from the replay menu.
constexpr int kGameShell = 4;
constexpr int kGameNone = 6;
const unsigned char kPlaybackCode[] = {0x6A, 0xFF, 0x68, 0xDB, 0x80, 0x8F, 0x00,
                                       0x64, 0xA1, 0x00, 0x00, 0x00, 0x00, 0x50};
const unsigned char kPlaybackModeCode[] = {0x8B, 0x0D, 0xEC, 0xBB, 0xA2, 0x00, 0x83,
                                           0xB9, 0x94, 0x00, 0x00, 0x00, 0x06};
const unsigned char kRecorderUpdateCode[] = {0x8B, 0x0D, 0xF4, 0xB9, 0xA2, 0x00,
                                             0x8B, 0x11, 0xFF, 0x52, 0x10};
// The logic frames the game runs before the replay starts, about two seconds at the menu without
// the shell map, which runs about six a second.
constexpr LONG kFramesBeforePlayback = 12;

// The game's AsciiString buffer is a reference count, the allocated size and the text. Its count
// stays far above zero, so the game never frees this static buffer.
struct AsciiStringData {
    unsigned short refCount;
    unsigned short allocated;
    char text[MAX_PATH];
};

AsciiStringData g_name = {0x4000, MAX_PATH, {}};
bool g_active = false;
bool g_started = false;
volatile LONG g_frames = 0;
DWORD g_thread = 0;
void* g_realUpdate = nullptr;

void Log(const char* line) {
    std::wstring path = g_documents + L"\\legacy_player.log";
    HANDLE file = Real_CreateFileW(path.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ, nullptr,
                                   OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        return;
    }
    char time[24];
    int length = sprintf_s(time, "%8.3f s  ", (GetTickCount() - g_loaded) / 1000.0);
    DWORD written = 0;
    WriteFile(file, time, static_cast<DWORD>(length), &written, nullptr);
    WriteFile(file, line, static_cast<DWORD>(strlen(line)), &written, nullptr);
    WriteFile(file, "\r\n", 2, &written, nullptr);
    CloseHandle(file);
}

bool Matches(uintptr_t address, const unsigned char* code, size_t size) {
    return memcmp(reinterpret_cast<const void*>(address), code, size) == 0;
}

bool IsSteamGameDat() {
    auto base = reinterpret_cast<const unsigned char*>(GetModuleHandleW(nullptr));
    auto dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(base);
    auto nt = reinterpret_cast<const IMAGE_NT_HEADERS32*>(base + dos->e_lfanew);
    return reinterpret_cast<uintptr_t>(base) == 0x400000 &&
           nt->FileHeader.TimeDateStamp == kTimeDateStamp &&
           nt->OptionalHeader.SizeOfImage > kTheRecorder - 0x400000 &&
           Matches(kPlaybackFile, kPlaybackCode, sizeof(kPlaybackCode)) &&
           Matches(kPlaybackModeRead, kPlaybackModeCode, sizeof(kPlaybackModeCode)) &&
           Matches(kRecorderUpdateCall, kRecorderUpdateCode, sizeof(kRecorderUpdateCode));
}

// The replay name after -replay on the command line, or nothing without one.
std::string ReplayName() {
    int count = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &count);
    std::string name;
    for (int index = 1; argv != nullptr && index + 1 < count; ++index) {
        if (_wcsicmp(argv[index], L"-replay") == 0) {
            name = Narrow(argv[index + 1]);
            break;
        }
    }
    LocalFree(argv);
    return name;
}

bool IsGameDat() {
    wchar_t exe[MAX_PATH];
    DWORD size = GetModuleFileNameW(nullptr, exe, MAX_PATH);
    const wchar_t* name = size > 0 && size < MAX_PATH ? wcsrchr(exe, L'\\') : nullptr;
    return name != nullptr && _wcsicmp(name + 1, L"game.dat") == 0;
}

// A game.dat asked for a replay must be the Steam game.dat, the only retail executable whose
// addresses are known, or the hook refuses to load.
bool Configure() {
    std::string name = ReplayName();
    if (name.empty() || !IsGameDat()) {
        return true;
    }
    if (!IsSteamGameDat() || name.size() >= sizeof(g_name.text)) {
        return false;
    }
    strcpy_s(g_name.text, name.c_str());
    g_active = true;
    g_skipIntro = true;
    return true;
}

// The logic frame of TheGameLogic, which GameLogic::update reads at offset 0x3C.
constexpr uintptr_t kFrameOffset = 0x3C;
// How often the log notes the game mode and the logic frame once the replay runs.
constexpr DWORD kLogEveryMs = 5000;

void __fastcall Hook_RecorderUpdate(void* self, void* unused) {
    g_thread = GetCurrentThreadId();
    InterlockedIncrement(&g_frames);
    reinterpret_cast<void(__fastcall*)(void*, void*)>(g_realUpdate)(self, unused);
}

// Notes a change of the game mode at once, and the mode and logic frame every few seconds.
void LogProgress(const unsigned char* logic) {
    static int s_mode = -1;
    static DWORD s_logged = 0;
    int mode = *reinterpret_cast<const int*>(logic + kGameModeOffset);
    DWORD now = GetTickCount();
    if (mode == s_mode && (!g_started || now - s_logged < kLogEveryMs)) {
        return;
    }
    s_mode = mode;
    s_logged = now;
    DWORD owner = 0;
    GetWindowThreadProcessId(GetForegroundWindow(), &owner);
    char line[96];
    sprintf_s(line, "retail: game mode %d, logic frame %u, %s", mode,
              *reinterpret_cast<const unsigned*>(logic + kFrameOffset),
              owner == GetCurrentProcessId() ? "in front" : "in the background");
    Log(line);
}

// The game's message pump calls this between frames. It hooks the recorder's update to count
// logic frames and then starts the replay once, on the thread that runs the game.
void Tick() {
    const unsigned char* logic = *reinterpret_cast<const unsigned char* const*>(kTheGameLogic);
    if (logic != nullptr) {
        LogProgress(logic);
    }
    if (g_started) {
        return;
    }
    void* recorder = *reinterpret_cast<void* const*>(kTheRecorder);
    if (recorder == nullptr) {
        return;
    }
    if (g_realUpdate == nullptr) {
        void** slot = *reinterpret_cast<void***>(recorder) + kUpdateSlot;
        DWORD protection = 0;
        if (!VirtualProtect(slot, sizeof(void*), PAGE_READWRITE, &protection)) {
            g_started = true;
            Log("retail: the recorder update could not be hooked");
            return;
        }
        g_realUpdate = *slot;
        *slot = reinterpret_cast<void*>(&Hook_RecorderUpdate);
        VirtualProtect(slot, sizeof(void*), protection, &protection);
        Log("retail: counting frames");
        return;
    }
    if (logic == nullptr || GetCurrentThreadId() != g_thread) {
        return;
    }
    int mode = *reinterpret_cast<const int*>(logic + kGameModeOffset);
    if (g_frames < kFramesBeforePlayback || (mode != kGameShell && mode != kGameNone)) {
        return;
    }
    g_started = true;
    auto playbackFile =
        reinterpret_cast<unsigned char(__fastcall*)(void*, void*, AsciiStringData*)>(kPlaybackFile);
    Log(playbackFile(recorder, nullptr, &g_name) != 0 ? "retail: playback started"
                                                       : "retail: playback refused");
}

}  // namespace retail

BOOL WINAPI Hook_PeekMessageA(LPMSG message, HWND window, UINT first, UINT last, UINT remove) {
    if (retail::g_active) {
        retail::Tick();
    }
    return Real_PeekMessageA(message, window, first, last, remove);
}

#define HOOKS(X)                 \
    X(SetCurrentDirectoryA)      \
    X(SetCurrentDirectoryW)      \
    X(SHGetSpecialFolderPathA)   \
    X(SHGetSpecialFolderPathW)   \
    X(SHGetFolderPathA)          \
    X(SHGetFolderPathW)          \
    X(SHGetKnownFolderPath)      \
    X(SHGetSpecialFolderLocation) \
    X(PeekMessageA)              \
    X(CreateFileA)               \
    X(CreateFileW)               \
    X(GetFileAttributesA)        \
    X(GetFileAttributesW)        \
    X(GetFileAttributesExA)      \
    X(GetFileAttributesExW)      \
    X(FindFirstFileA)            \
    X(FindFirstFileW)            \
    X(FindFirstFileExA)          \
    X(FindFirstFileExW)

#define ATTACH(name) DetourAttach(&reinterpret_cast<PVOID&>(Real_##name), Hook_##name);
#define DETACH(name) DetourDetach(&reinterpret_cast<PVOID&>(Real_##name), Hook_##name);

std::wstring Variable(LPCWSTR name) {
    wchar_t value[MAX_PATH];
    DWORD size = GetEnvironmentVariableW(name, value, MAX_PATH);
    return size > 0 && size < MAX_PATH ? WithoutTrailingSlash(value) : std::wstring();
}

bool Configure() {
    g_loaded = GetTickCount();
    g_retail = Variable(L"GO_LEGACY_RETAIL");
    g_documents = Variable(L"GO_LEGACY_DOCUMENTS");
    wchar_t exe[MAX_PATH];
    DWORD size = GetModuleFileNameW(nullptr, exe, MAX_PATH);
    if (size == 0 || size >= MAX_PATH) {
        return false;
    }
    g_client = exe;
    g_client.resize(g_client.find_last_of(L'\\'));
    return !g_retail.empty() && !g_documents.empty();
}

}  // namespace

BOOL WINAPI DllMain(HINSTANCE, DWORD reason, LPVOID) {
    if (DetourIsHelperProcess()) {
        return TRUE;
    }
    if (reason == DLL_PROCESS_ATTACH) {
        DetourRestoreAfterWith();
        if (!Configure() || !retail::Configure()) {
            return FALSE;
        }
        DetourTransactionBegin();
        DetourUpdateThread(GetCurrentThread());
        HOOKS(ATTACH)
        return DetourTransactionCommit() == NO_ERROR;
    }
    if (reason == DLL_PROCESS_DETACH) {
        DetourTransactionBegin();
        DetourUpdateThread(GetCurrentThread());
        HOOKS(DETACH)
        DetourTransactionCommit();
    }
    return TRUE;
}
