// Test-only MSI binary. Links no PnP, SCM or driver code. The output
// belongs in a disposable prefix only and has its own package identity.
#include "../DriverMessages.h"
using namespace drivers;
extern "C" __declspec(dllexport) UINT __stdcall ConfigureStreamingDrivers(MSIHANDLE session) {
    auto fixture=[](const wchar_t* scenario) {
        return GetFileAttributesW((wstring(L"C:\\driver-test-")+scenario).c_str())!=INVALID_FILE_ATTRIBUTES;
    };
    send(session,Device::USB,Status::Checking,L"");
    send(session,Device::USB,fixture(L"unavailable")?Status::Unavailable:Status::Ready,
        fixture(L"unavailable")?L"Shared USB/IP controller not available. Check Device Manager.":L"");
    send(session,Device::Display,Status::Checking,L"");
    if (fixture(L"restart")) send(session,Device::Display,Status::RestartRequired,L"");
    else if (fixture(L"retained") || fixture(L"diagnostic")) {
        send(session,Device::Display,Status::Retained,L"Kept driver version 1.6.3.0.");
        if (fixture(L"diagnostic"))
            send(session,Device::Display,Status::Failed,L"Display repair failed: the existing device could not be started. Check the display service and try again.");
    } else send(session,Device::Display,Status::Ready,L"");
    // Deliberately return success even if there was a repair error.
    return ERROR_SUCCESS;
}
