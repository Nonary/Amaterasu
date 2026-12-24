#pragma once
#include <string>

namespace drivers {
    enum class Device { Display, USB };
    enum class Status { Checking, Ready, Retained, RestartRequired, Unavailable, Failed };
    struct Failure { std::wstring message; };
    struct Existing {
        bool present = false;
        bool ready = false;
        bool restart = false;
        std::wstring reason;
    };

    // Installation and tests use this exact decision logic. The fixture
    // supplies inert devices. A retained display cannot mask a service failure.
    template<class Platform>
    bool Configure(Platform& platform) {
        Device active = Device::Display;
        try {
            platform.verify();
            for (Device device : {Device::USB, Device::Display}) {
                active = device;
                platform.report(device, Status::Checking, L"");
                auto state = platform.inspect(device);
                if (state.present) {
                    if (state.restart) {
                        if (device == Device::Display) platform.ensureService(true);
                        platform.report(device, Status::RestartRequired, state.reason);
                        continue;
                    }
                    if (!state.ready) {
                        platform.report(device, Status::Unavailable, state.reason);
                        continue;
                    }
                    platform.report(device, Status::Retained, state.reason);
                } else {
                    // Probe ownership before adding any new display hardware.
                    if (device == Device::Display) platform.checkService();
                    bool restart = platform.install(device);
                    if (restart) {
                        if (device == Device::Display) platform.ensureService(true);
                        platform.report(device, Status::RestartRequired, L"");
                        continue;
                    }
                }
                if (device == Device::Display) platform.ensureService(false);
                if (!state.present) platform.report(device, Status::Ready, L"");
            }
            return true;
        } catch (const Failure& e) {
            platform.report(active, Status::Failed, e.message);
        } catch (...) {
            platform.report(active, Status::Failed, L"Unable to check streaming drivers. Review the setup log and run Repair.");
        }
        return false;
    }
}
