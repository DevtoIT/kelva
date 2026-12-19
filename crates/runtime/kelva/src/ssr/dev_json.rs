use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use kelva_kbp::TaggedSlot;

use crate::handle::SealedHandle;
use crate::ssr::context::TrustedHtml;

pub trait ToDevIrJson {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String);

    fn write_dev_ir_json(&self, out: &mut String) {
        self.write_dev_ir_json_with_handles(&[], out);
    }
}

impl ToDevIrJson for () {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_null(out);
    }
}

impl ToDevIrJson for bool {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_bool(out, *self);
    }
}

impl ToDevIrJson for i32 {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_i32(out, *self);
    }
}

impl ToDevIrJson for i64 {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_i64(out, *self);
    }
}

impl ToDevIrJson for f64 {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_f64(out, *self);
    }
}

impl ToDevIrJson for str {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_str(out, self);
    }
}

impl ToDevIrJson for String {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_str(out, self);
    }
}

impl ToDevIrJson for TrustedHtml {
    fn write_dev_ir_json_with_handles(&self, _handles: &[&[u8]], out: &mut String) {
        write_dev_val_str(out, self.as_str());
    }
}

impl ToDevIrJson for TaggedSlot {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        write_dev_val_handle(out, *self, handles);
    }
}

impl<T> ToDevIrJson for SealedHandle<T> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        write_dev_val_handle(out, self.as_slot(), handles);
    }
}

impl<T: ToDevIrJson> ToDevIrJson for Option<T> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        match self {
            Some(inner) => inner.write_dev_ir_json_with_handles(handles, out),
            None => write_dev_val_null(out),
        }
    }
}

impl<T: ToDevIrJson> ToDevIrJson for Vec<T> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        out.push_str("{\"List\":[");
        for (idx, item) in self.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            item.write_dev_ir_json_with_handles(handles, out);
        }
        out.push_str("]}");
    }
}

impl<K: ToDevIrJson, V: ToDevIrJson> ToDevIrJson for BTreeMap<K, V> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        out.push_str("{\"Map\":[");
        for (idx, (k, v)) in self.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('[');
            k.write_dev_ir_json_with_handles(handles, out);
            out.push(',');
            v.write_dev_ir_json_with_handles(handles, out);
            out.push(']');
        }
        out.push_str("]}");
    }
}

impl<K: ToDevIrJson, V: ToDevIrJson, S> ToDevIrJson for HashMap<K, V, S> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        out.push_str("{\"Map\":[");
        for (idx, (k, v)) in self.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('[');
            k.write_dev_ir_json_with_handles(handles, out);
            out.push(',');
            v.write_dev_ir_json_with_handles(handles, out);
            out.push(']');
        }
        out.push_str("]}");
    }
}

impl<T: ToDevIrJson> ToDevIrJson for BTreeSet<T> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        out.push_str("{\"Set\":[");
        for (idx, item) in self.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            item.write_dev_ir_json_with_handles(handles, out);
        }
        out.push_str("]}");
    }
}

impl<T: ToDevIrJson, S> ToDevIrJson for HashSet<T, S> {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        out.push_str("{\"Set\":[");
        for (idx, item) in self.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            item.write_dev_ir_json_with_handles(handles, out);
        }
        out.push_str("]}");
    }
}

impl<T: ToDevIrJson + ?Sized> ToDevIrJson for &T {
    fn write_dev_ir_json_with_handles(&self, handles: &[&[u8]], out: &mut String) {
        (**self).write_dev_ir_json_with_handles(handles, out);
    }
}

pub fn write_dev_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn write_dev_val_null(out: &mut String) {
    out.push_str("\"Null\"");
}

pub fn write_dev_val_bool(out: &mut String, v: bool) {
    out.push_str(if v {
        "{\"Bool\":true}"
    } else {
        "{\"Bool\":false}"
    });
}

pub fn write_dev_val_i32(out: &mut String, v: i32) {
    let _ = write!(out, "{{\"I32\":{v}}}");
}

pub fn write_dev_val_i64(out: &mut String, v: i64) {
    let _ = write!(out, "{{\"I64\":{v}}}");
}

pub fn write_dev_val_timestamp(out: &mut String, v: i64) {
    let _ = write!(out, "{{\"Timestamp\":{v}}}");
}

pub fn write_dev_val_f64(out: &mut String, v: f64) {
    if v.is_finite() {
        let normalized = if v == 0.0 { 0.0 } else { v };
        let _ = write!(out, "{{\"F64\":{normalized}}}");
    } else {
        write_dev_val_null(out);
    }
}

pub fn write_dev_val_str(out: &mut String, s: &str) {
    out.push_str("{\"Str\":");
    write_dev_json_str(out, s);
    out.push('}');
}

pub fn write_dev_val_bytes(out: &mut String, bytes: &[u8]) {
    out.push_str("{\"Bytes\":[");
    write_byte_array(out, bytes);
    out.push_str("]}");
}

pub fn write_dev_val_handle(out: &mut String, slot: TaggedSlot, handles: &[&[u8]]) {
    let stateless = slot.subtype == 0x01;
    let bytes = handles.get(slot.payload as usize).copied().unwrap_or(&[]);
    let _ = write!(out, "{{\"Handle\":{{\"stateless\":{stateless},\"bytes\":[");
    write_byte_array(out, bytes);
    out.push_str("]}}");
}

fn write_byte_array(out: &mut String, bytes: &[u8]) {
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{b}");
    }
}
