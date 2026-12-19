// The hook of the legacy player (docs/REPLAYS.md) keeps a legacy Generals Online client on the
// retail game folder and on a sandbox Documents folder.
//
// SetCurrentDirectory to the client's own folder goes to the retail folder instead. Paths below
// <retail>\Maps and <retail>\GeneralsOnlineGameData go to the client's folder, where the build's
// archive keeps them, and so does <retail>\GeneralsOnline_settings.json, the settings file older
// clients move into the Documents one, so a file there never reaches the sandbox. The Documents folder of SHGetSpecialFolderPath, SHGetFolderPath and
// SHGetKnownFolderPath is the sandbox folder.
//
// The player sets GO_LEGACY_RETAIL and GO_LEGACY_DOCUMENTS, and without them the hook refuses to
// load, so the client never runs outside the sandbox.

#include <windows.h>
#include <shlobj.h>
#include <knownfolders.h>
#include <string>
#include "detours.h"

namespace {

std::wstring g_retail;
std::wstring g_documents;
std::wstring g_client;

// Folders, and one file, the client keeps of its own instead of the retail folder's.
const wchar_t* const kClientFolders[] = {L"Maps", L"GeneralsOnlineGameData",
                                         L"GeneralsOnline_settings.json"};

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

#define HOOKS(X)                 \
    X(SetCurrentDirectoryA)      \
    X(SetCurrentDirectoryW)      \
    X(SHGetSpecialFolderPathA)   \
    X(SHGetSpecialFolderPathW)   \
    X(SHGetFolderPathA)          \
    X(SHGetFolderPathW)          \
    X(SHGetKnownFolderPath)      \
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
        if (!Configure()) {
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
