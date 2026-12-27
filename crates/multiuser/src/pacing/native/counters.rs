//! PDH exposes per-PID WDDM engine time without requiring the newer DXCore
//! state queries. Do not fall back to a single machine utilization number.
#![allow(unsafe_code)]
use super::super::Engine;
use std::ptr::{null, null_mut};
use windows_sys::{Win32::System::Performance::*, core::w};

pub(super) struct Query {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buffer: Vec<PDH_RAW_COUNTER_ITEM_W>,
}

impl Query {
    pub fn new() -> Option<Self> {
        let mut this = Self {
            query: null_mut(),
            counter: null_mut(),
            buffer: Vec::new(),
        };
        // SAFETY: local real-time query, terminated counter path, live output
        // slots. Closing the query also closes the registered counter.
        unsafe {
            if PdhOpenQueryW(null(), 0, &mut this.query) != 0
                || PdhAddEnglishCounterW(
                    this.query,
                    w!(r"\GPU Engine(*)\Running Time"),
                    0,
                    &mut this.counter,
                ) != 0
            {
                return None;
            }
        }
        Some(this)
    }

    pub fn collect(&mut self) -> Option<Vec<(u32, Engine, u64)>> {
        let mut bytes = 0;
        let mut count = 0;
        // SAFETY: the query and counter live through this call. PDH puts the
        // array and its names in the same byte buffer. Reject growth races.
        unsafe {
            if PdhCollectQueryData(self.query) != 0
                || PdhGetRawCounterArrayW(self.counter, &mut bytes, &mut count, null_mut())
                    != PDH_MORE_DATA
                || !(1..=4_194_304).contains(&bytes)
            {
                return None;
            }
            let length = (bytes as usize).div_ceil(size_of::<PDH_RAW_COUNTER_ITEM_W>());
            self.buffer
                .resize(length, PDH_RAW_COUNTER_ITEM_W::default());
            if PdhGetRawCounterArrayW(
                self.counter,
                &mut bytes,
                &mut count,
                self.buffer.as_mut_ptr(),
            ) != 0
            {
                return None;
            }
        }
        let end = self.buffer.as_ptr_range().end as usize;
        let mut rows = Vec::new();
        for entry in self.buffer.get(..count as usize)? {
            let start = entry.szName as usize;
            if start < self.buffer.as_ptr() as usize || start >= end || !start.is_multiple_of(2) {
                return None;
            }
            // SAFETY: pointer is inside the aligned PDH buffer. Inspect only
            // the terminated name (not padding in other array entries).
            let mut n = 0;
            let limit = ((end - start) / 2).min(512);
            let name = unsafe {
                while n < limit && *entry.szName.add(n) != 0 {
                    n += 1;
                }
                if n == limit {
                    return None;
                }
                String::from_utf16(std::slice::from_raw_parts(entry.szName, n)).ok()?
            };
            if let Some((pid, engine)) = Engine::parse(&name) {
                let raw = entry.RawValue;
                if !matches!(raw.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
                    return None;
                }
                rows.push((pid, engine, raw.FirstValue.try_into().ok()?));
            }
        }
        (!rows.is_empty()).then_some(rows)
    }
}
impl Drop for Query {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // SAFETY: only this object owns the query.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}
