#pragma once
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <bcrypt.h>
#include <memory>
#include <vector>
#include <array>
#include <string>
#include "DriverPolicy.h"

namespace drivers {
    using std::wstring;
    struct FileDigest { const wchar_t* file; const char* digest; };
    #include "DriverFiles.h"

    [[noreturn]] inline void fail(const wstring& operation, DWORD code = GetLastError()) {
        wchar_t message[512]{};
        FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            nullptr, code, 0, message, ARRAYSIZE(message), nullptr);
        wstring reason = message;
        while (!reason.empty() && iswspace(reason.back())) reason.pop_back();
        throw Failure{operation + L" (Windows error " + std::to_wstring(code) + L"). " + reason};
    }

    inline void safePath(const wstring& path, bool directory) {
        DWORD a = GetFileAttributesW(path.c_str());
        if (a == INVALID_FILE_ATTRIBUTES) fail(L"Cannot find " + path);
        if ((a & FILE_ATTRIBUTE_REPARSE_POINT) != 0 || ((a & FILE_ATTRIBUTE_DIRECTORY) != 0) != directory)
            throw Failure{L"Unexpected link or file type at " + path + L". Check the folder and run Repair."};
    }

    struct FileCloser { void operator()(HANDLE h) const { CloseHandle(h); } };
    using File = std::unique_ptr<void, FileCloser>;

    // Hold the verified bytes read-only until SetupAPI has consumed them.
    inline File checkedFile(const wstring& path, const char* expected) {
        safePath(path, false);
        HANDLE raw = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
        if (raw == INVALID_HANDLE_VALUE) fail(L"Cannot open " + path);
        File file(raw);
        BY_HANDLE_FILE_INFORMATION info{};
        if (!GetFileInformationByHandle(raw,&info)) fail(L"Cannot check " + path);
        if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) || info.nFileSizeHigh ||
            info.nFileSizeLow > 128u * 1024 * 1024) throw Failure{L"Unexpected driver file at " + path};
        std::vector<UCHAR> bytes(info.nFileSizeLow);
        DWORD read = 0;
        if (!ReadFile(raw,bytes.data(),info.nFileSizeLow,&read,nullptr) || read != info.nFileSizeLow)
            fail(L"Cannot read " + path);
        BCRYPT_ALG_HANDLE alg = nullptr;
        std::array<UCHAR,32> digest{};
        if (BCryptOpenAlgorithmProvider(&alg,BCRYPT_SHA256_ALGORITHM,nullptr,0) < 0)
            throw Failure{L"Windows cannot check driver package integrity."};
        auto status = BCryptHash(alg,nullptr,0,bytes.data(),read,digest.data(),static_cast<ULONG>(digest.size()));
        BCryptCloseAlgorithmProvider(alg,0);
        const char* digits = "0123456789abcdef";
        std::string actual;
        for (auto b : digest) {
            actual += digits[b >> 4];
            actual += digits[b & 15];
        }
        if (status < 0 || actual != expected)
            throw Failure{L"File verification failed for " + path + L". Run Repair with the original installer."};
        return file;
    }

    inline std::vector<File> verifyBundle(const wstring& root) {
        safePath(root,true);
        for (const auto child : {L"\\drivers",L"\\drivers\\Display",L"\\drivers\\USBIP"})
            safePath(root+child,true);
        std::vector<File> locks;
        for (const auto& input : DriverDigests)
            locks.push_back(checkedFile(root + L"\\" + input.file,input.digest));
        locks.push_back(checkedFile(root + L"\\streaming-host-display.exe",ServiceDigest));
        return locks;
    }

    inline const wchar_t* nameOf(Device d) {
        return d == Device::Display ? L"Display" : L"USB";
    }
    inline const wchar_t* stateOf(Status s) {
        switch (s) {
            case Status::Checking: return L"Checking";
            case Status::Ready: return L"Ready";
            case Status::Retained: return L"Retained";
            case Status::RestartRequired: return L"RestartRequired";
            case Status::Unavailable: return L"Unavailable";
            default: return L"Failed";
        }
    }
    inline wstring event(Device d, Status s, wstring message) {
        for (auto& c : message) if (c == '\r' || c == '\n' || c == '|') c = ' ';
        return wstring(L"Amaterasu.Setup.Driver|") + nameOf(d) + L"|" + stateOf(s) + L"|" + message;
    }
}
