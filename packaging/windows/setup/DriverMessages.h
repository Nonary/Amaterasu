#pragma once
#include "DriverChecks.h"
#include <msi.h>
#include <msiquery.h>

namespace drivers {
    inline void send(MSIHANDLE session,Device device,Status state,const wstring& detail) {
        PMSIHANDLE record=MsiCreateRecord(1);
        wstring message=event(device,state,detail);
        MsiRecordSetStringW(record,0,L"[1]");
        MsiRecordSetStringW(record,1,message.c_str());
        MsiProcessMessage(session,INSTALLMESSAGE_INFO,record);
        if (state==Status::RestartRequired) MsiSetMode(session,MSIRUNMODE_REBOOTATEND,TRUE);
    }
}
