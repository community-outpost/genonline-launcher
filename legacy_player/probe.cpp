// A stand-in for a legacy client in the launcher's tests (tests/slow/legacy_player.rs) that does
// what the client does at start and writes what it sees to the file named by its first argument.

#include <windows.h>
#include <shlobj.h>
#include <knownfolders.h>
#include <stdio.h>

int wmain(int argc, wchar_t** argv) {
    if (argc < 2) {
        return 2;
    }
    FILE* out = nullptr;
    if (_wfopen_s(&out, argv[1], L"w") != 0) {
        return 3;
    }
    char folder[MAX_PATH];
    GetModuleFileNameA(nullptr, folder, MAX_PATH);
    *strrchr(folder, '\\') = '\0';
    SetCurrentDirectoryA(folder);
    char cwd[MAX_PATH];
    GetCurrentDirectoryA(MAX_PATH, cwd);
    fprintf(out, "cwd=%s\n", cwd);
    char documents[MAX_PATH] = "";
    SHGetSpecialFolderPathA(nullptr, documents, CSIDL_PERSONAL, FALSE);
    fprintf(out, "special=%s\n", documents);
    PWSTR known = nullptr;
    if (SUCCEEDED(SHGetKnownFolderPath(FOLDERID_Documents, 0, nullptr, &known))) {
        fprintf(out, "known=%ls\n", known);
        CoTaskMemFree(known);
    }
    const char* files[] = {"retail.txt", "Maps\\probe\\probe.txt", "GeneralsOnlineGameData\\probe.txt",
                           "GeneralsOnline_settings.json"};
    for (const char* name : files) {
        char text[64] = "";
        FILE* file = nullptr;
        if (fopen_s(&file, name, "r") == 0) {
            fgets(text, sizeof(text), file);
            fclose(file);
        }
        fprintf(out, "%s=%s\n", name, text);
    }
    WIN32_FIND_DATAA found;
    HANDLE search = FindFirstFileA("Maps\\*", &found);
    int maps = 0;
    if (search != INVALID_HANDLE_VALUE) {
        do {
            maps += found.cFileName[0] != '.';
        } while (FindNextFileA(search, &found));
        FindClose(search);
    }
    fprintf(out, "maps=%d\n", maps);
    fclose(out);
    return 7;
}
