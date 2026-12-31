// MSI commit action for the two in-box streaming components. SetupAPI owns
// publisher and driver-store policy. No certificates, shell commands, global
// driver updates, reboots, or changes to existing services/devices.
#include "DriverMessages.h"
#include <initguid.h>
#include <devpkey.h>
#include <devguid.h>
#include <cfgmgr32.h>
#include <msi.h>
#include <msiquery.h>
#include <setupapi.h>
#include <newdev.h>
#include <shlobj.h>
#include <knownfolders.h>
#include <winsvc.h>

namespace drivers {
    constexpr GUID DisplayInterface = {0x5f894d6c,0x3a69,0x48a2,{0x86,0xef,0xe4,0xc6,0x71,0x93,0x2d,0x63}};
    constexpr GUID UsbInterface = {0xb4030c06,0xdc5f,0x4fcc,{0x87,0xeb,0xe5,0x51,0x5a,0x09,0x35,0xc0}};
    constexpr auto ServiceName = L"AmaterasuDisplay";

    static wstring programs() {
        PWSTR path = nullptr;
        if (FAILED(SHGetKnownFolderPath(FOLDERID_ProgramFiles,0,nullptr,&path)))
            throw Failure{L"Windows could not locate Program Files."};
        wstring value(path);
        CoTaskMemFree(path);
        safePath(value,true);
        return value;
    }

    const wchar_t* hardware(Device d) {
        return d == Device::Display ? L"Root\\SunshineVirtualDisplay" : L"ROOT\\USBIP_WIN2\\UDE";
    }

    struct DeviceSet {
        HDEVINFO set;
        explicit DeviceSet(HDEVINFO raw): set(raw) {
            if (set == INVALID_HANDLE_VALUE) fail(L"Cannot open the Windows device list");
        }
        ~DeviceSet() { SetupDiDestroyDeviceInfoList(set); }
        DeviceSet(const DeviceSet&) = delete;
        DeviceSet& operator=(const DeviceSet&) = delete;
    };

    bool available(Device device) {
        const GUID& iface = device == Device::Display ? DisplayInterface : UsbInterface;
        DeviceSet devices(SetupDiGetClassDevsW(&iface,nullptr,nullptr,DIGCF_DEVICEINTERFACE|DIGCF_PRESENT));
        SP_DEVICE_INTERFACE_DATA data{};
        data.cbSize = sizeof(data);
        if (SetupDiEnumDeviceInterfaces(devices.set,nullptr,&iface,0,&data)) return true;
        if (GetLastError() != ERROR_NO_MORE_ITEMS) fail(L"Cannot check the streaming device interface");
        return false;
    }

    bool hasService(const wchar_t* name) {
        wstring key = wstring(L"SYSTEM\\CurrentControlSet\\Services\\") + name;
        HKEY result = nullptr;
        auto rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE,key.c_str(),0,KEY_QUERY_VALUE,&result);
        if (rc == ERROR_FILE_NOT_FOUND) return false;
        if (rc != ERROR_SUCCESS) fail(L"Cannot check the installed service",rc);
        RegCloseKey(result);
        return true;
    }

    // Check every root, including disabled and non-present instances.
    Existing inspectDevice(Device d) {
        DeviceSet roots(SetupDiGetClassDevsW(nullptr,L"ROOT",nullptr,DIGCF_ALLCLASSES));
        SP_DEVINFO_DATA data{};
        data.cbSize = sizeof(data);
        for (DWORD i=0; SetupDiEnumDeviceInfo(roots.set,i,&data); ++i) {
            wchar_t ids[8192]{};
            DWORD kind{}, count{};
            if (!SetupDiGetDeviceRegistryPropertyW(roots.set,&data,SPDRP_HARDWAREID,&kind,
                    reinterpret_cast<BYTE*>(ids),sizeof(ids)-2,&count)) {
                if (GetLastError() == ERROR_INVALID_DATA) continue;
                fail(L"Cannot check installed driver identifiers");
            }
            if (kind != REG_MULTI_SZ) continue;
            for (auto id=ids; *id; id+=wcslen(id)+1) {
                if (_wcsicmp(id,hardware(d)) != 0) continue;
                ULONG flags{}, problem{};
                const auto result = CM_Get_DevNode_Status(&flags,&problem,data.DevInst,0);
                if (result == CR_SUCCESS && (flags & DN_NEED_RESTART || problem == CM_PROB_NEED_RESTART))
                    return {true,false,true,L"An existing driver needs a Windows restart."};
                if (result != CR_SUCCESS || !(flags & DN_STARTED) || (flags & DN_HAS_PROBLEM) || !available(d))
                    return {true,false,false,L"The existing device is unavailable. Check Device Manager and repair its original installation."};
                wchar_t version[128]{};
                DEVPROPTYPE type{};
                bool versioned = SetupDiGetDevicePropertyW(roots.set,&data,&DEVPKEY_Device_DriverVersion,
                    &type,reinterpret_cast<PBYTE>(version),sizeof(version)-2,nullptr,0) && type == DEVPROP_TYPE_STRING;
                if (d == Device::Display) {
                    unsigned a{},b{},c{},e{};
                    if (!versioned || swscanf_s(version,L"%u.%u.%u.%u",&a,&b,&c,&e)!=4 ||
                        a<1 || (a==1 && (b<6 || (b==6 && c<3))))
                        return {true,false,false,L"The existing display driver is older or its version is unknown. Check for a compatible driver update."};
                }
                return {true,true,false,versioned ? wstring(L"Kept driver version ") + version + L"." : L"Kept the existing driver."};
            }
        }
        if (GetLastError()!=ERROR_NO_MORE_ITEMS) fail(L"Cannot finish checking installed hardware");
        if (available(d)) return {true,true,false,L"Kept the active shared device."};
        if (d == Device::USB && (hasService(L"usbip2_ude") || hasService(L"usbip2_filter")))
            return {true,false,false,L"Shared USB/IP components are installed but the controller is unavailable. Restart Windows or repair that installation."};
        return {};
    }

    bool stage(const wstring& inf) {
        // Stage only. Never request a hardware-ID-wide update of existing devices.
        if (SetupCopyOEMInfW(inf.c_str(),nullptr,SPOST_PATH,SP_COPY_NOOVERWRITE,nullptr,0,nullptr,nullptr))
            return false;
        DWORD rc=GetLastError();
        if (rc==ERROR_FILE_EXISTS) return false;
        if (rc==ERROR_SUCCESS_REBOOT_REQUIRED || rc==ERROR_SUCCESS_RESTART_REQUIRED) return true;
        fail(L"Windows could not stage " + inf + L". Check the driver publisher and the Windows SetupAPI log",rc);
    }

    bool needsRestart(HDEVINFO set, SP_DEVINFO_DATA& device) {
        SP_DEVINSTALL_PARAMS_W params{};
        params.cbSize=sizeof(params);
        if (!SetupDiGetDeviceInstallParamsW(set,&device,&params)) fail(L"Cannot read device restart status");
        return (params.Flags & (DI_NEEDREBOOT|DI_NEEDRESTART)) != 0;
    }

    bool newRoot(Device d) {
        if (inspectDevice(d).present)
            throw Failure{L"Another setup added this device. The existing installation was left unchanged. Run Repair."};
        const GUID& cls = d == Device::Display ? GUID_DEVCLASS_DISPLAY : GUID_DEVCLASS_USB;
        DeviceSet devices(SetupDiCreateDeviceInfoList(&cls,nullptr));
        SP_DEVINFO_DATA data{};
        data.cbSize=sizeof(data);
        if (!SetupDiCreateDeviceInfoW(devices.set,d==Device::Display?L"Display":L"USB",&cls,nullptr,nullptr,DICD_GENERATE_ID,&data))
            fail(L"Cannot create the virtual device");
        wstring id(hardware(d));
        id.push_back(0);
        if (!SetupDiSetDeviceRegistryPropertyW(devices.set,&data,SPDRP_HARDWAREID,
            reinterpret_cast<const BYTE*>(id.c_str()),static_cast<DWORD>((id.size()+1)*sizeof(wchar_t))))
            fail(L"Cannot set the virtual device identifier");
        if (!SetupDiCallClassInstaller(DIF_REGISTERDEVICE,devices.set,&data)) fail(L"Cannot register the virtual device");
        try {
            bool reboot=needsRestart(devices.set,data);
            BOOL need=FALSE;
            if (!DiInstallDevice(nullptr,devices.set,&data,nullptr,0,&need)) fail(L"Windows could not bind the virtual device");
            wchar_t service[128]{};
            if (!SetupDiGetDeviceRegistryPropertyW(devices.set,&data,SPDRP_SERVICE,nullptr,
                    reinterpret_cast<BYTE*>(service),sizeof(service)-2,nullptr))
                fail(L"Cannot confirm which driver Windows selected");
            if (_wcsicmp(service,d==Device::Display?L"WUDFRd":L"usbip2_ude")!=0)
                throw Failure{L"Windows selected an unexpected driver for the virtual device."};
            if (reboot || need || needsRestart(devices.set,data)) return true;
            for (int i=0; i<40; ++i) {
                if (available(d)) return false;
                Sleep(250);
            }
            // A device can be bound successfully before Windows publishes
            // the interface. Report the outstanding restart, never "Ready".
            return true;
        } catch (...) {
            // Roll back this new root only, never a shared or previous device.
            SetupDiCallClassInstaller(DIF_REMOVE,devices.set,&data);
            throw;
        }
    }

    struct ServiceHandle {
        SC_HANDLE handle;
        explicit ServiceHandle(SC_HANDLE value): handle(value) {}
        ~ServiceHandle() { if (handle) CloseServiceHandle(handle); }
        ServiceHandle(const ServiceHandle&) = delete;
        ServiceHandle& operator=(const ServiceHandle&) = delete;
    };

    bool servicePresent(SC_HANDLE scm, const wstring& target, bool pending) {
        ServiceHandle current(OpenServiceW(scm,ServiceName,SERVICE_QUERY_CONFIG|SERVICE_QUERY_STATUS));
        if (!current.handle) {
            if (GetLastError()==ERROR_SERVICE_DOES_NOT_EXIST) return false;
            fail(L"Cannot check the Amaterasu display service");
        }
        std::vector<BYTE> buffer(8192);
        auto cfg=reinterpret_cast<QUERY_SERVICE_CONFIGW*>(buffer.data());
        DWORD bytes{};
        if (!QueryServiceConfigW(current.handle,cfg,static_cast<DWORD>(buffer.size()),&bytes))
            fail(L"Cannot verify the Amaterasu display service");
        if (_wcsicmp(cfg->lpBinaryPathName,(L"\""+target+L"\"").c_str()) != 0 ||
            _wcsicmp(cfg->lpServiceStartName,L"LocalSystem") != 0)
            throw Failure{L"Another service uses the name AmaterasuDisplay. Check its installation before running Repair."};
        safePath(target.substr(0,target.rfind('\\')),true);
        auto verified = checkedFile(target,ServiceDigest);
        SERVICE_STATUS state{};
        if (!QueryServiceStatus(current.handle,&state)) fail(L"Cannot check the Amaterasu display service");
        if (state.dwCurrentState!=SERVICE_RUNNING && !pending)
            throw Failure{L"AmaterasuDisplay is not running. Start it in Windows Services, then run Repair."};
        return true;
    }

    void manageService(const wstring& root, bool probeOnly, bool pending) {
        wstring folder = programs()+L"\\AmaterasuDisplay", target = folder+L"\\amaterasu-display.exe";
        ServiceHandle manager(OpenSCManagerW(nullptr,nullptr,SC_MANAGER_CONNECT|SC_MANAGER_CREATE_SERVICE));
        if (!manager.handle) fail(L"Cannot contact Windows Services");
        if (servicePresent(manager.handle,target,pending)) return;
        if (GetFileAttributesW(folder.c_str())!=INVALID_FILE_ATTRIBUTES || GetLastError()!=ERROR_FILE_NOT_FOUND)
            throw Failure{L"Check the existing AmaterasuDisplay folder under Program Files before running Repair. Setup left it unchanged."};
        if (probeOnly) return;
        if (!CreateDirectoryW(folder.c_str(),nullptr)) fail(L"Cannot create the private display service folder");
        bool copied=false, started=false;
        try {
            safePath(folder,true);
            if (!CopyFileW((root+L"\\streaming-host-display.exe").c_str(),target.c_str(),TRUE))
                fail(L"Cannot copy the display service");
            copied=true;
            auto verified=checkedFile(target,ServiceDigest);
            wstring command=L"\""+target+L"\"";
            ServiceHandle service(CreateServiceW(manager.handle,ServiceName,L"Amaterasu Virtual Display",
                SERVICE_CHANGE_CONFIG|SERVICE_QUERY_STATUS|SERVICE_START|DELETE,SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,SERVICE_ERROR_NORMAL,command.c_str(),nullptr,nullptr,nullptr,nullptr,nullptr));
            if (!service.handle) fail(L"Cannot register the display service");
            try {
                wchar_t privileges[] = L"SeChangeNotifyPrivilege\0";
                SERVICE_REQUIRED_PRIVILEGES_INFOW config{privileges};
                if (!ChangeServiceConfig2W(service.handle,SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,&config))
                    fail(L"Cannot limit the display service privileges");
                if (!ChangeServiceConfigW(service.handle,SERVICE_NO_CHANGE,SERVICE_AUTO_START,SERVICE_NO_CHANGE,
                    nullptr,nullptr,nullptr,nullptr,nullptr,nullptr,nullptr))
                    fail(L"Cannot configure the display service");
                if (pending) return;
                if (!StartServiceW(service.handle,0,nullptr)) fail(L"Cannot start the new display service");
                started=true;
                for (int i=0;i<40;++i) {
                    SERVICE_STATUS state{};
                    if (!QueryServiceStatus(service.handle,&state)) fail(L"Cannot check the new display service");
                    if (state.dwCurrentState==SERVICE_RUNNING) return;
                    if (state.dwCurrentState!=SERVICE_START_PENDING) break;
                    Sleep(250);
                }
                throw Failure{L"AmaterasuDisplay did not reach Running. Open Windows Services and check its status before running Repair."};
            } catch (...) {
                if (!started) DeleteService(service.handle);
                throw;
            }
        } catch (...) {
            if (!started) {
                if (copied) DeleteFileW(target.c_str());
                RemoveDirectoryW(folder.c_str());
            }
            throw;
        }
    }

    struct Machine {
        MSIHANDLE session;
        wstring root;
        std::vector<File> locks;
        void verify() {
            wchar_t path[MAX_PATH]{};
            DWORD length = MAX_PATH;
            if (MsiGetPropertyW(session,L"CustomActionData",path,&length) != ERROR_SUCCESS ||
                length < 4 || !iswalpha(path[0]) || path[1] != L':' || path[2] != L'\\')
                throw Failure{L"Missing local installation folder for driver setup."};
            root = path;
            if (root.back() == L'\\') root.pop_back();
            if (root.size() < 4 || root.find(L':',2) != wstring::npos ||
                root.find(L"..") != wstring::npos || root.find(L'/') != wstring::npos ||
                GetDriveTypeW(root.substr(0,3).c_str()) != DRIVE_FIXED)
                throw Failure{L"Invalid installation folder for driver setup."};
            for (auto pos = root.find(L'\\',3); pos != wstring::npos; pos = root.find(L'\\',pos+1))
                safePath(root.substr(0,pos),true);
            locks=verifyBundle(root);
        }
        void report(Device d,Status s,const wstring& detail) const {
            send(session,d,s,detail);
        }
        Existing inspect(Device d) const { return inspectDevice(d); }
        bool install(Device d) const {
            bool restart=false;
            if (d==Device::Display) restart=stage(root+L"\\drivers\\Display\\SunshineVirtualDisplayDriver.inf");
            else {
                restart=stage(root+L"\\drivers\\USBIP\\usbip2_filter.inf");
                restart=stage(root+L"\\drivers\\USBIP\\usbip2_ude.inf") || restart;
            }
            return newRoot(d) || restart;
        }
        void checkService() const { manageService(root,true,false); }
        void ensureService(bool pending) const { manageService(root,false,pending); }
    };
}

extern "C" __declspec(dllexport) UINT __stdcall ConfigureStreamingDrivers(MSIHANDLE session) {
    try {
        drivers::Machine machine{session,{},{}};
        return drivers::Configure(machine) ? ERROR_SUCCESS : ERROR_INSTALL_FAILURE;
    } catch (...) { return ERROR_INSTALL_FAILURE; }
}
