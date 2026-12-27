// The test never registers a provider, opens a listener or requests a logon.
#include "seat_display.cpp"
#include <cstdio>
#include <cstdlib>
#define CHECK(test) do { if (!(test)) { std::fprintf(stderr, "failed line %d\n", __LINE__); std::exit(1); } } while (0)

int main() {
  CHECK(!seat_listener(nullptr));
  CHECK(!seat_listener(L"RDP-Tcp"));
  CHECK(!seat_listener(L"Console"));
  CHECK(!seat_listener(L"Sunshine-Idd-Other"));
  CHECK(seat_listener(L"Sunshine-Idd"));
  constexpr wchar_t expected[] = L"SUNSHINE_REMOTE_IDDCX";
  wchar_t id[ARRAYSIZE(expected)] = {};
  CHECK(select_driver(nullptr, 1) == E_POINTER);
  CHECK(select_driver(id, 0) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
  id[0] = L'!';
  CHECK(FAILED(select_driver(id, ARRAYSIZE(id) - 1)) && !id[0]);
  CHECK(select_driver(id, ARRAYSIZE(id)) == S_OK && wcscmp(id, expected) == 0);
  auto dll = LoadLibraryExW(L"SunshineSeatDisplay.dll", nullptr, LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
  CHECK(dll);
  auto get = reinterpret_cast<decltype(&DllGetClassObject)>(GetProcAddress(dll, "DllGetClassObject"));
  auto unload = reinterpret_cast<decltype(&DllCanUnloadNow)>(GetProcAddress(dll, "DllCanUnloadNow"));
  CHECK(get && unload && unload() == S_OK);
  IClassFactory *factory = nullptr;
  CHECK(get(CLSID_NULL, IID_PPV_ARGS(&factory)) == CLASS_E_CLASSNOTAVAILABLE && !factory);
  CHECK(get(kProxyProtocolManagerClsid, IID_PPV_ARGS(&factory)) == S_OK && factory);
  CHECK(unload() == S_FALSE);
  CHECK(SUCCEEDED(CoInitializeEx(nullptr, COINIT_MULTITHREADED)));
  IWRdsProtocolManager *manager = nullptr;
  auto hr = factory->CreateInstance(nullptr, IID_PPV_ARGS(&manager));
  std::printf("Windows RDP Core manager query 0x%08lx\n", hr);
  if (SUCCEEDED(hr)) {
    IWRdsProtocolListener *listener = nullptr;
    wchar_t standard[] = L"RDP-Tcp";
    CHECK(manager->CreateListener(standard, &listener) == E_ACCESSDENIED && !listener);
    manager->Release();
  }
  factory->Release();
  CHECK(unload() == S_OK);
  FreeLibrary(dll);
  CoUninitialize();
  std::puts("Passed scoped selection, hardware ID, buffer and factory tests. No listener opened.");
  return FAILED(hr) ? 2 : 0;
}
