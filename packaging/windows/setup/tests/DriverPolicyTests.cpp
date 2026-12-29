// Compile instead of DriverActions.cpp. Does not contain PnP, service
// management or installation code. Only opens this build's staging files.
#include "../DriverChecks.h"
#include <iostream>

using namespace drivers;

struct Fixture {
    Existing display{}, usb{};
    int probes=0, usbChanges=0, displayChanges=0, newServices=0;
    bool failService=false, reboot=false, pending=false, reject=false;
    std::vector<wstring> events;
    void verify() const { if (reject) throw Failure{L"Invalid staged files."}; }
    void report(Device d,Status s,const wstring& detail) { events.push_back(event(d,s,detail)); }
    Existing inspect(Device device) const { return device==Device::Display ? display : usb; }
    bool install(Device device) {
        if (device==Device::Display) ++displayChanges;
        else ++usbChanges;
        return reboot;
    }
    void checkService() {++probes;}
    void ensureService(bool afterRestart) {
        if (failService) throw Failure{L"Display repair failed: the existing device could not be started. Check the display service and try again."};
        pending=afterRestart;
        ++newServices;
    }
};

void check(bool ok,const wchar_t* context) {
    if (!ok) throw Failure{context};
    std::wcout << L"PASS " << context << L"\n";
}

int wmain(int argc,wchar_t** argv) {
    if (argc!=2) return 87;
    try {
        auto locks=verifyBundle(argv[1]);
        check(locks.size()==12,L"Eleven locked driver files plus the approved display service verified");
        bool failed=false;
        try { auto ignored=checkedFile(wstring(argv[1])+L"\\streaming-host-display.exe", DriverDigests[0].digest); }
        catch (const Failure&) { failed=true; }
        check(failed,L"Wrong service digest rejected");
        Fixture fresh;
        check(Configure(fresh) && fresh.usbChanges==1 && fresh.displayChanges==1 &&
            fresh.newServices==1 && fresh.probes==1 && !fresh.pending,L"First install selects both drivers and a restricted display service");
        Fixture existing;
        existing.usb={true,true,false,L"Kept the USB/IP driver."};
        existing.display={true,true,false,L"Kept driver version 1.6.3.0."};
        check(Configure(existing) && existing.usbChanges==0 && existing.displayChanges==0 &&
            existing.events.back().find(L"Display|Retained|")!=wstring::npos,L"Equal-version display and shared USB/IP are retained");
        existing.events.clear();
        existing.failService=true;
        check(!Configure(existing) && existing.displayChanges==0 && existing.events.size()==5 &&
            existing.events[3].find(L"Display|Retained|")!=wstring::npos &&
            existing.events[4].find(L"Display|Failed|Display repair failed")!=wstring::npos,
            L"Retained display cannot mask a service repair failure");
        for (const auto& line:existing.events) std::wcout<<line<<L"\n";
        Fixture disabled;
        disabled.display={true,false,false,L"Existing display not available."};
        disabled.usb={true,false,false,L"Existing USB/IP unavailable."};
        check(Configure(disabled) && disabled.usbChanges==0 && disabled.displayChanges==0 && disabled.newServices==0 &&
            disabled.events.back().find(L"Display|Unavailable|")!=wstring::npos,L"Unavailable shared devices are never replaced");
        Fixture waiting;
        waiting.reboot=true;
        check(Configure(waiting) && waiting.pending && waiting.events.back().find(L"RestartRequired|")!=wstring::npos,
            L"Restart explicitly reported without requesting one");
        Fixture invalid;
        invalid.reject=true;
        check(!Configure(invalid) && invalid.usbChanges==0 && invalid.displayChanges==0 && invalid.newServices==0,
            L"Verification failure stops all driver operations");
        return 0;
    } catch(const Failure& f) { std::wcerr<<f.message<<L"\n"; return 1; }
}
