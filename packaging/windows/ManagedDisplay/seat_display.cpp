// Based on Nonary/vibeshine 8fc46fe150, docs/duo_session/source-patches,
// rdpcore_proxy_provider.cpp. Use only with a dedicated RDS protocol
// provider. Standard RDP transport and sign-in remain with Windows.
// No listener registration, credential handling, logging or OS changes.
#include <atomic>
#include <new>
#include <windows.h>
#include <strsafe.h>
#include <wtsprotocol.h>

namespace {

  const CLSID kProxyProtocolManagerClsid = {
    0xd71dbc73,
    0x0cc8,
    0x426c,
    {0xa0, 0xdf, 0x64, 0x26, 0xb3, 0xfe, 0xaa, 0x55}
  };
  constexpr wchar_t kRdpCoreProtocolManagerClsid[] = L"{5828227c-20cf-4408-b73f-73ab70b8849f}";
  constexpr wchar_t kRemoteIddHardwareId[] = L"SUNSHINE_REMOTE_IDDCX";

  std::atomic<long> g_object_count {0};
  std::atomic<long> g_lock_count {0};

  // Only an explicitly provisioned Sunshine listener may opt in. Never
  // change an inbox listener, the console or a running WTS desktop.
  bool seat_listener(const wchar_t *name) noexcept {
    return name && wcscmp(name, L"Sunshine-Idd") == 0;
  }

  HRESULT select_driver(WCHAR *id, DWORD count) noexcept {
    if (!id) return E_POINTER;
    if (count < ARRAYSIZE(kRemoteIddHardwareId)) {
      if (count) id[0] = 0;
      return HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
    }
    return StringCchCopyW(id, count, kRemoteIddHardwareId);
  }

  class ConnectionProxy final:
      public IWRdsProtocolConnection,
      public IWRdsWddmIddProps,
      public IWRdsWddmIddProps1 {
   public:
    static HRESULT
      Create(IWRdsProtocolConnection *inner, ConnectionProxy **proxy) {
      if (!inner || !proxy) {
        return E_POINTER;
      }
      *proxy = nullptr;
      auto *created = new (std::nothrow) ConnectionProxy(inner);
      if (!created) {
        return E_OUTOFMEMORY;
      }
      if (!created->inner_props_ && !created->inner_props1_) {
        created->Release();
        return E_NOINTERFACE;
      }
      *proxy = created;
      return S_OK;
    }

    HRESULT STDMETHODCALLTYPE
      QueryInterface(REFIID iid, void **object) override {
      if (!object) {
        return E_POINTER;
      }
      *object = nullptr;
      if (IsEqualIID(iid, IID_IUnknown) || IsEqualIID(iid, __uuidof(IWRdsProtocolConnection))) {
        *object = static_cast<IWRdsProtocolConnection *>(this);
      } else if (IsEqualIID(iid, __uuidof(IWRdsWddmIddProps)) && inner_props_) {
        *object = static_cast<IWRdsWddmIddProps *>(this);
      } else if (IsEqualIID(iid, __uuidof(IWRdsWddmIddProps1)) && inner_props1_) {
        *object = static_cast<IWRdsWddmIddProps1 *>(this);
      } else {
        const HRESULT hr = inner_->QueryInterface(iid, object);
        return hr;
      }
      AddRef();
      return S_OK;
    }

    ULONG STDMETHODCALLTYPE
      AddRef() override {
      return ++references_;
    }

    ULONG STDMETHODCALLTYPE
      Release() override {
      const ULONG remaining = --references_;
      if (!remaining) {
        delete this;
      }
      return remaining;
    }

    HRESULT STDMETHODCALLTYPE GetLogonErrorRedirector(IWRdsProtocolLogonErrorRedirector **value) override {
      return inner_->GetLogonErrorRedirector(value);
    }
    HRESULT STDMETHODCALLTYPE AcceptConnection() override {
      return inner_->AcceptConnection();
    }
    HRESULT STDMETHODCALLTYPE GetClientData(WRDS_CLIENT_DATA *value) override {
      return inner_->GetClientData(value);
    }
    HRESULT STDMETHODCALLTYPE GetClientMonitorData(UINT *count, UINT *primary) override {
      return inner_->GetClientMonitorData(count, primary);
    }
    HRESULT STDMETHODCALLTYPE GetUserCredentials(WRDS_USER_CREDENTIAL *value) override {
      return inner_->GetUserCredentials(value);
    }
    HRESULT STDMETHODCALLTYPE GetLicenseConnection(IWRdsProtocolLicenseConnection **value) override {
      return inner_->GetLicenseConnection(value);
    }
    HRESULT STDMETHODCALLTYPE AuthenticateClientToSession(WRDS_SESSION_ID *value) override {
      return inner_->AuthenticateClientToSession(value);
    }
    HRESULT STDMETHODCALLTYPE NotifySessionId(WRDS_SESSION_ID *value, HANDLE_PTR handle) override {
      return inner_->NotifySessionId(value, handle);
    }
    HRESULT STDMETHODCALLTYPE GetInputHandles(HANDLE_PTR *keyboard, HANDLE_PTR *mouse, HANDLE_PTR *beep) override {
      return inner_->GetInputHandles(keyboard, mouse, beep);
    }
    HRESULT STDMETHODCALLTYPE GetVideoHandle(HANDLE_PTR *video) override {
      return inner_->GetVideoHandle(video);
    }
    HRESULT STDMETHODCALLTYPE ConnectNotify(ULONG session_id) override {
      return inner_->ConnectNotify(session_id);
    }
    HRESULT STDMETHODCALLTYPE IsUserAllowedToLogon(
      ULONG session_id,
      HANDLE_PTR token,
      WCHAR *domain,
      WCHAR *user
    ) override {
      return inner_->IsUserAllowedToLogon(session_id, token, domain, user);
    }
    HRESULT STDMETHODCALLTYPE SessionArbitrationEnumeration(
      HANDLE_PTR token,
      BOOL single_session,
      ULONG *sessions,
      ULONG *count
    ) override {
      return inner_->SessionArbitrationEnumeration(token, single_session, sessions, count);
    }
    HRESULT STDMETHODCALLTYPE LogonNotify(
      HANDLE_PTR token,
      WCHAR *user,
      WCHAR *domain,
      WRDS_SESSION_ID *session,
      PWRDS_CONNECTION_SETTINGS settings
    ) override {
      return inner_->LogonNotify(token, user, domain, session, settings);
    }
    HRESULT STDMETHODCALLTYPE PreDisconnect(ULONG reason) override {
      return inner_->PreDisconnect(reason);
    }
    HRESULT STDMETHODCALLTYPE DisconnectNotify() override {
      return inner_->DisconnectNotify();
    }
    HRESULT STDMETHODCALLTYPE Close() override {
      return inner_->Close();
    }
    HRESULT STDMETHODCALLTYPE GetProtocolStatus(WRDS_PROTOCOL_STATUS *status) override {
      return inner_->GetProtocolStatus(status);
    }
    HRESULT STDMETHODCALLTYPE GetLastInputTime(ULONG64 *last_input) override {
      return inner_->GetLastInputTime(last_input);
    }
    HRESULT STDMETHODCALLTYPE SetErrorInfo(ULONG error) override {
      return inner_->SetErrorInfo(error);
    }
    HRESULT STDMETHODCALLTYPE CreateVirtualChannel(
      CHAR *endpoint,
      BOOL is_static,
      ULONG priority,
      ULONG_PTR *channel
    ) override {
      return inner_->CreateVirtualChannel(endpoint, is_static, priority, channel);
    }
    HRESULT STDMETHODCALLTYPE QueryProperty(
      GUID type,
      ULONG in_count,
      ULONG out_count,
      PWRDS_PROPERTY_VALUE in_values,
      PWRDS_PROPERTY_VALUE out_values
    ) override {
      return inner_->QueryProperty(type, in_count, out_count, in_values, out_values);
    }
    HRESULT STDMETHODCALLTYPE GetShadowConnection(IWRdsProtocolShadowConnection **shadow) override {
      return inner_->GetShadowConnection(shadow);
    }
    HRESULT STDMETHODCALLTYPE NotifyCommandProcessCreated(ULONG session_id) override {
      return inner_->NotifyCommandProcessCreated(session_id);
    }

    HRESULT STDMETHODCALLTYPE GetHardwareId(WCHAR *hardware_id, DWORD count) override {
      return select_driver(hardware_id, count);
    }

    HRESULT STDMETHODCALLTYPE OnDriverLoad(ULONG session_id, HANDLE_PTR driver_handle) override {
      // The protocol stack owns this handle. The session broker opens its
      // own device by session ID. No inbox RdpIdd control requests apply.
      auto handle = reinterpret_cast<HANDLE>(driver_handle);
      if (!handle || handle == INVALID_HANDLE_VALUE) return E_HANDLE;
      if (!CloseHandle(handle)) return HRESULT_FROM_WIN32(GetLastError());
      return session_id && session_id != MAXDWORD ? S_OK : E_INVALIDARG;
    }

    HRESULT STDMETHODCALLTYPE OnDriverLoad(ULONG session_id, LPCWSTR device_instance) override {
      if (!session_id || session_id == MAXDWORD || !device_instance || !*device_instance)
        return E_INVALIDARG;
      return S_OK;
    }

    HRESULT STDMETHODCALLTYPE OnDriverUnload(ULONG) override {
      return S_OK;
    }

    HRESULT STDMETHODCALLTYPE EnableWddmIdd(BOOL enabled) override {
      return inner_props_ ? inner_props_->EnableWddmIdd(enabled) : E_NOINTERFACE;
    }

   private:
    explicit ConnectionProxy(IWRdsProtocolConnection *inner): inner_(inner) {
      ++g_object_count;
      inner_->AddRef();
      inner_->QueryInterface(__uuidof(IWRdsWddmIddProps), reinterpret_cast<void **>(&inner_props_));
      inner_->QueryInterface(__uuidof(IWRdsWddmIddProps1), reinterpret_cast<void **>(&inner_props1_));
    }

    ~ConnectionProxy() {
      if (inner_props1_) {
        inner_props1_->Release();
      }
      if (inner_props_) {
        inner_props_->Release();
      }
      inner_->Release();
      --g_object_count;
    }

    std::atomic<ULONG> references_ {1};
    IWRdsProtocolConnection *inner_ = nullptr;
    IWRdsWddmIddProps *inner_props_ = nullptr;
    IWRdsWddmIddProps1 *inner_props1_ = nullptr;
  };

  class ListenerCallbackProxy final: public IWRdsProtocolListenerCallback {
   public:
    explicit ListenerCallbackProxy(IWRdsProtocolListenerCallback *outer): outer_(outer) {
      ++g_object_count;
      outer_->AddRef();
    }

    HRESULT STDMETHODCALLTYPE
      QueryInterface(REFIID iid, void **object) override {
      if (!object) {
        return E_POINTER;
      }
      *object = nullptr;
      if (!IsEqualIID(iid, IID_IUnknown) && !IsEqualIID(iid, __uuidof(IWRdsProtocolListenerCallback))) {
        return E_NOINTERFACE;
      }
      *object = static_cast<IWRdsProtocolListenerCallback *>(this);
      AddRef();
      return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
      return ++references_;
    }

    ULONG STDMETHODCALLTYPE Release() override {
      const ULONG remaining = --references_;
      if (!remaining) {
        delete this;
      }
      return remaining;
    }

    HRESULT STDMETHODCALLTYPE OnConnected(
      IWRdsProtocolConnection *connection,
      PWRDS_CONNECTION_SETTINGS settings,
      IWRdsProtocolConnectionCallback **callback
    ) override {
      ConnectionProxy *proxy = nullptr;
      HRESULT hr = ConnectionProxy::Create(connection, &proxy);
      if (FAILED(hr)) {
        return hr;
      }
      hr = outer_->OnConnected(proxy, settings, callback);
      proxy->Release();
      return hr;
    }

   private:
    ~ListenerCallbackProxy() {
      outer_->Release();
      --g_object_count;
    }

    std::atomic<ULONG> references_ {1};
    IWRdsProtocolListenerCallback *outer_ = nullptr;
  };

  class ListenerProxy final: public IWRdsProtocolListener {
   public:
    explicit ListenerProxy(IWRdsProtocolListener *inner): inner_(inner) {
      ++g_object_count;
    }

    HRESULT STDMETHODCALLTYPE
      QueryInterface(REFIID iid, void **object) override {
      if (!object) {
        return E_POINTER;
      }
      *object = nullptr;
      if (IsEqualIID(iid, IID_IUnknown) || IsEqualIID(iid, __uuidof(IWRdsProtocolListener))) {
        *object = static_cast<IWRdsProtocolListener *>(this);
        AddRef();
        return S_OK;
      }
      return inner_->QueryInterface(iid, object);
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
      return ++references_;
    }

    ULONG STDMETHODCALLTYPE Release() override {
      const ULONG remaining = --references_;
      if (!remaining) {
        delete this;
      }
      return remaining;
    }

    HRESULT STDMETHODCALLTYPE GetSettings(
      WRDS_LISTENER_SETTING_LEVEL level,
      PWRDS_LISTENER_SETTINGS settings
    ) override {
      return inner_->GetSettings(level, settings);
    }

    HRESULT STDMETHODCALLTYPE StartListen(IWRdsProtocolListenerCallback *callback) override {
      if (!callback) {
        return E_POINTER;
      }
      auto *proxy = new (std::nothrow) ListenerCallbackProxy(callback);
      if (!proxy) {
        return E_OUTOFMEMORY;
      }
      const HRESULT hr = inner_->StartListen(proxy);
      if (SUCCEEDED(hr)) {
        if (callback_proxy_) {
          callback_proxy_->Release();
        }
        callback_proxy_ = proxy;
      } else {
        proxy->Release();
      }
      return hr;
    }

    HRESULT STDMETHODCALLTYPE StopListen() override {
      const HRESULT hr = inner_->StopListen();
      if (callback_proxy_) {
        callback_proxy_->Release();
        callback_proxy_ = nullptr;
      }
      return hr;
    }

   private:
    ~ListenerProxy() {
      if (callback_proxy_) {
        callback_proxy_->Release();
      }
      inner_->Release();
      --g_object_count;
    }

    std::atomic<ULONG> references_ {1};
    IWRdsProtocolListener *inner_ = nullptr;
    ListenerCallbackProxy *callback_proxy_ = nullptr;
  };

  class ManagerProxy final: public IWRdsProtocolManager {
   public:
    static HRESULT
      Create(ManagerProxy **proxy) {
      if (!proxy) {
        return E_POINTER;
      }
      *proxy = nullptr;
      CLSID inner_class = {};
      HRESULT hr = CLSIDFromString(kRdpCoreProtocolManagerClsid, &inner_class);
      if (FAILED(hr)) {
        return hr;
      }
      IWRdsProtocolManager *inner = nullptr;
      hr = CoCreateInstance(
        inner_class,
        nullptr,
        CLSCTX_INPROC_SERVER,
        __uuidof(IWRdsProtocolManager),
        reinterpret_cast<void **>(&inner)
      );
      if (FAILED(hr)) {
        return hr;
      }
      auto *created = new (std::nothrow) ManagerProxy(inner);
      if (!created) {
        inner->Release();
        return E_OUTOFMEMORY;
      }
      *proxy = created;
      return S_OK;
    }

    HRESULT STDMETHODCALLTYPE
      QueryInterface(REFIID iid, void **object) override {
      if (!object) {
        return E_POINTER;
      }
      *object = nullptr;
      if (IsEqualIID(iid, IID_IUnknown) || IsEqualIID(iid, __uuidof(IWRdsProtocolManager))) {
        *object = static_cast<IWRdsProtocolManager *>(this);
        AddRef();
        return S_OK;
      }
      return inner_->QueryInterface(iid, object);
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
      return ++references_;
    }

    ULONG STDMETHODCALLTYPE Release() override {
      const ULONG remaining = --references_;
      if (!remaining) {
        delete this;
      }
      return remaining;
    }

    HRESULT STDMETHODCALLTYPE Initialize(IWRdsProtocolSettings *settings, PWRDS_SETTINGS values) override {
      return inner_->Initialize(settings, values);
    }

    HRESULT STDMETHODCALLTYPE CreateListener(WCHAR *name, IWRdsProtocolListener **listener) override {
      if (!listener) {
        return E_POINTER;
      }
      *listener = nullptr;
      if (!seat_listener(name)) return E_ACCESSDENIED;
      IWRdsProtocolListener *inner_listener = nullptr;
      HRESULT hr = inner_->CreateListener(name, &inner_listener);
      if (FAILED(hr)) {
        return hr;
      }
      auto *proxy = new (std::nothrow) ListenerProxy(inner_listener);
      if (!proxy) {
        inner_listener->Release();
        return E_OUTOFMEMORY;
      }
      *listener = proxy;
      return S_OK;
    }

    HRESULT STDMETHODCALLTYPE NotifyServiceStateChange(WRDS_SERVICE_STATE *state) override {
      return inner_->NotifyServiceStateChange(state);
    }
    HRESULT STDMETHODCALLTYPE NotifySessionOfServiceStart(WRDS_SESSION_ID *session) override {
      return inner_->NotifySessionOfServiceStart(session);
    }
    HRESULT STDMETHODCALLTYPE NotifySessionOfServiceStop(WRDS_SESSION_ID *session) override {
      return inner_->NotifySessionOfServiceStop(session);
    }
    HRESULT STDMETHODCALLTYPE NotifySessionStateChange(WRDS_SESSION_ID *session, ULONG event_id) override {
      return inner_->NotifySessionStateChange(session, event_id);
    }
    HRESULT STDMETHODCALLTYPE NotifySettingsChange(PWRDS_SETTINGS settings) override {
      return inner_->NotifySettingsChange(settings);
    }
    HRESULT STDMETHODCALLTYPE Uninitialize() override {
      return inner_->Uninitialize();
    }

   private:
    explicit ManagerProxy(IWRdsProtocolManager *inner): inner_(inner) {
      ++g_object_count;
    }

    ~ManagerProxy() {
      inner_->Release();
      --g_object_count;
    }

    std::atomic<ULONG> references_ {1};
    IWRdsProtocolManager *inner_ = nullptr;
  };

  class ClassFactory final: public IClassFactory {
   public:
    ClassFactory() {
      ++g_object_count;
    }

    HRESULT STDMETHODCALLTYPE
      QueryInterface(REFIID iid, void **object) override {
      if (!object) {
        return E_POINTER;
      }
      *object = nullptr;
      if (!IsEqualIID(iid, IID_IUnknown) && !IsEqualIID(iid, IID_IClassFactory)) {
        return E_NOINTERFACE;
      }
      *object = static_cast<IClassFactory *>(this);
      AddRef();
      return S_OK;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
      return ++references_;
    }

    ULONG STDMETHODCALLTYPE Release() override {
      const ULONG remaining = --references_;
      if (!remaining) {
        delete this;
      }
      return remaining;
    }

    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown *outer, REFIID iid, void **object) override {
      if (!object) return E_POINTER;
      *object = nullptr;
      if (outer) {
        return CLASS_E_NOAGGREGATION;
      }
      ManagerProxy *manager = nullptr;
      HRESULT hr = ManagerProxy::Create(&manager);
      if (FAILED(hr)) {
        return hr;
      }
      hr = manager->QueryInterface(iid, object);
      manager->Release();
      return hr;
    }

    HRESULT STDMETHODCALLTYPE LockServer(BOOL lock) override {
      if (lock) {
        ++g_lock_count;
      } else {
        --g_lock_count;
      }
      return S_OK;
    }

   private:
    ~ClassFactory() {
      --g_object_count;
    }

    std::atomic<ULONG> references_ {1};
  };

}  // namespace

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, void *) {
  if (reason == DLL_PROCESS_ATTACH) {
    DisableThreadLibraryCalls(module);
  }
  return TRUE;
}

extern "C" HRESULT __stdcall DllCanUnloadNow() {
  return g_object_count.load() == 0 && g_lock_count.load() == 0 ? S_OK : S_FALSE;
}

extern "C" HRESULT __stdcall DllGetClassObject(REFCLSID class_id, REFIID iid, void **object) {
  if (!object) return E_POINTER;
  *object = nullptr;
  if (!IsEqualCLSID(class_id, kProxyProtocolManagerClsid)) {
    return CLASS_E_CLASSNOTAVAILABLE;
  }
  auto *factory = new (std::nothrow) ClassFactory();
  if (!factory) {
    return E_OUTOFMEMORY;
  }
  const HRESULT hr = factory->QueryInterface(iid, object);
  factory->Release();
  return hr;
}
