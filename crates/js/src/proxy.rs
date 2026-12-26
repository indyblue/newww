//! Proxy internal methods.

use crate::atom::PropKey;
use crate::context::*;
use crate::object::*;
use crate::props::apply_descriptor;
use crate::shape::*;
use crate::value::{JsResult, Value};

type Trap = (Object, Object, Option<Object>);

impl Context {
    /// (target, handler, trap function if defined).
    fn proxy_trap(&mut self, p: &ProxyData, name: &str) -> JsResult<Trap> {
        self.check_stack()?;
        let pair = p.pair.borrow().clone();
        let Some((target, handler)) = pair else {
            return Err(self.type_error(&format!("Cannot perform '{name}' on a proxy that has been revoked")));
        };
        let trap = self.get_method(&Value::Object(handler.clone()), name)?;
        Ok((target, handler, trap))
    }
    fn call_trap(&mut self, trap: Object, handler: Object, args: &[Value]) -> JsResult<Value> {
        self.call(&Value::Object(trap), &Value::Object(handler), args)
    }
    fn proxy_err<T>(&mut self, trap: &str, why: &str) -> JsResult<T> {
        Err(self.type_error(&format!("'{trap}' on proxy: {why}")))
    }

    pub(crate) fn proxy_get(&mut self, p: &ProxyData, key: &PropKey, receiver: &Value) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(p, "get")?;
        let Some(trap) = trap else { return self.get_with(&t, key, Some(receiver)) };
        let v = self.call_trap(trap, h, &[t.clone().into(), key.to_value(), receiver.clone()])?;
        if let Some(cur) = self.get_own(&t, key)?
            && !cur.configurable()
        {
            match &cur.slot {
                Slot::Accessor(a) if a.get.is_none() && !v.is_undefined() => {
                    return self.proxy_err("get", "accessor without getter must report undefined");
                }
                Slot::Value(c) if !cur.writable() && !c.same_value(&v) => {
                    return self.proxy_err("get", "read-only property value mismatch");
                }
                _ => {}
            }
        }
        Ok(v)
    }

    pub(crate) fn proxy_set(&mut self, p: &ProxyData, key: &PropKey, v: Value, receiver: &Value) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "set")?;
        let Some(trap) = trap else { return self.set_with(&t, key, v, Some(receiver)) };
        let args = [t.clone().into(), key.to_value(), v.clone(), receiver.clone()];
        if !self.call_trap(trap, h, &args)?.truthy() {
            return Ok(false);
        }
        if let Some(cur) = self.get_own(&t, key)?
            && !cur.configurable()
        {
            match &cur.slot {
                Slot::Accessor(a) if a.set.is_none() => {
                    return self.proxy_err("set", "accessor without setter");
                }
                Slot::Value(c) if !cur.writable() && !c.same_value(&v) => {
                    return self.proxy_err("set", "read-only property value mismatch");
                }
                _ => {}
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_has(&mut self, p: &ProxyData, key: &PropKey) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "has")?;
        let Some(trap) = trap else { return self.has_property(&t, key) };
        let r = self.call_trap(trap, h, &[t.clone().into(), key.to_value()])?.truthy();
        if !r && let Some(cur) = self.get_own(&t, key)? {
            if !cur.configurable() {
                return self.proxy_err("has", "cannot hide a non-configurable property");
            }
            if !self.is_extensible(&t)? {
                return self.proxy_err("has", "cannot hide a property of a non-extensible target");
            }
        }
        Ok(r)
    }

    pub(crate) fn proxy_delete(&mut self, p: &ProxyData, key: &PropKey) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "deleteProperty")?;
        let Some(trap) = trap else { return self.delete(&t, key) };
        if !self.call_trap(trap, h, &[t.clone().into(), key.to_value()])?.truthy() {
            return Ok(false);
        }
        if let Some(cur) = self.get_own(&t, key)? {
            if !cur.configurable() {
                return self.proxy_err("deleteProperty", "property is non-configurable");
            }
            if !self.is_extensible(&t)? {
                return self.proxy_err("deleteProperty", "target is non-extensible");
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_get_own(&mut self, p: &ProxyData, key: &PropKey) -> JsResult<Option<Prop>> {
        let trap_name = "getOwnPropertyDescriptor";
        let (t, h, trap) = self.proxy_trap(p, trap_name)?;
        let Some(trap) = trap else { return self.get_own(&t, key) };
        let r = self.call_trap(trap, h, &[t.clone().into(), key.to_value()])?;
        if !r.is_object() && !r.is_undefined() {
            return self.proxy_err(trap_name, "trap returned neither object nor undefined");
        }
        let cur = self.get_own(&t, key)?;
        if r.is_undefined() {
            if let Some(cur) = cur {
                if !cur.configurable() {
                    return self.proxy_err(trap_name, "cannot hide a non-configurable property");
                }
                if !self.is_extensible(&t)? {
                    return self.proxy_err(trap_name, "target is non-extensible");
                }
            }
            return Ok(None);
        }
        let ext = self.is_extensible(&t)?;
        let d = self.to_desc(&r)?;
        let Some((slot, flags)) = apply_descriptor(None, true, &d) else { return Ok(None) };
        let full = Desc {
            value: d.value.clone().or((!d.is_accessor()).then_some(Value::Undefined)),
            get: d.is_accessor().then(|| d.get.clone().flatten()),
            set: d.is_accessor().then(|| d.set.clone().flatten()),
            writable: (!d.is_accessor()).then_some(d.writable == Some(true)),
            enumerable: Some(d.enumerable == Some(true)),
            configurable: Some(d.configurable == Some(true)),
        };
        if apply_descriptor(cur.as_ref(), ext, &full).is_none() {
            return self.proxy_err(trap_name, "descriptor is incompatible with the target");
        }
        if flags & CONFIGURABLE == 0 {
            match &cur {
                Some(c) if !c.configurable() => {
                    if full.writable == Some(false) && c.writable() {
                        return self.proxy_err(trap_name, "cannot report a writable property as read-only");
                    }
                }
                _ => return self.proxy_err(trap_name, "cannot report a configurable property as non-configurable"),
            }
        }
        Ok(slot.map(|slot| Prop { slot, flags }))
    }

    pub(crate) fn proxy_define(&mut self, p: &ProxyData, key: &PropKey, d: Desc) -> JsResult<bool> {
        let trap_name = "defineProperty";
        let (t, h, trap) = self.proxy_trap(p, trap_name)?;
        let Some(trap) = trap else { return self.define_own(&t, key, d) };
        let desc = self.new_object();
        if let Some(v) = &d.value {
            self.def(&desc, K::value, v.clone(), ALL);
        }
        if let Some(v) = d.writable {
            self.def(&desc, K::writable, v, ALL);
        }
        if let Some(v) = &d.get {
            self.def(&desc, K::get, v.clone(), ALL);
        }
        if let Some(v) = &d.set {
            self.def(&desc, K::set, v.clone(), ALL);
        }
        if let Some(v) = d.enumerable {
            self.def(&desc, K::enumerable, v, ALL);
        }
        if let Some(v) = d.configurable {
            self.def(&desc, K::configurable, v, ALL);
        }
        if !self.call_trap(trap, h, &[t.clone().into(), key.to_value(), desc.into()])?.truthy() {
            return Ok(false);
        }
        let cur = self.get_own(&t, key)?;
        let ext = self.is_extensible(&t)?;
        let not_conf = d.configurable == Some(false);
        match &cur {
            None => {
                if !ext {
                    return self.proxy_err(trap_name, "target is non-extensible");
                }
                if not_conf {
                    return self.proxy_err(trap_name, "cannot define a non-configurable property missing on the target");
                }
            }
            Some(c) => {
                if apply_descriptor(cur.as_ref(), ext, &d).is_none() {
                    return self.proxy_err(trap_name, "descriptor is incompatible with the target");
                }
                if not_conf && c.configurable() {
                    return self.proxy_err(trap_name, "target property is configurable");
                }
                if !matches!(c.slot, Slot::Accessor(_)) && !c.configurable() && c.writable() && d.writable == Some(false) {
                    return self.proxy_err(trap_name, "target property is writable");
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_own_keys(&mut self, p: &ProxyData) -> JsResult<Vec<PropKey>> {
        let (t, h, trap) = self.proxy_trap(p, "ownKeys")?;
        let Some(trap) = trap else { return self.own_keys(&t) };
        let r = self.call_trap(trap, h, &[t.clone().into()])?;
        let list = self.list_from_array_like(&r)?;
        let mut keys: Vec<PropKey> = Vec::with_capacity(list.len());
        let mut seen = std::collections::HashSet::new();
        for v in &list {
            if !matches!(v, Value::String(_) | Value::Symbol(_)) {
                return self.proxy_err("ownKeys", "keys must be strings or symbols");
            }
            let k = self.to_key(v)?;
            if !seen.insert(k.clone()) {
                return self.proxy_err("ownKeys", "trap returned duplicate entries");
            }
            keys.push(k);
        }
        let ext = self.is_extensible(&t)?;
        let mut target_keys = Vec::new();
        for k in self.own_keys(&t)? {
            let fixed = self.get_own(&t, &k)?.is_some_and(|p| !p.configurable());
            target_keys.push((k, fixed));
        }
        let mut count = 0;
        for (k, fixed) in target_keys {
            if seen.contains(&k) {
                count += 1;
            } else if fixed || !ext {
                return self.proxy_err("ownKeys", "result misses a required target key");
            }
        }
        if !ext && count != keys.len() {
            return self.proxy_err("ownKeys", "extra keys for a non-extensible target");
        }
        Ok(keys)
    }

    pub(crate) fn proxy_get_proto(&mut self, p: &ProxyData) -> JsResult<Option<Object>> {
        // Only proxies make chains without an end.
        self.poll()?;
        let (t, h, trap) = self.proxy_trap(p, "getPrototypeOf")?;
        let Some(trap) = trap else { return self.get_proto(&t) };
        let r = match self.call_trap(trap, h, &[t.clone().into()])? {
            Value::Object(o) => Some(o),
            Value::Null => None,
            _ => return self.proxy_err("getPrototypeOf", "trap returned neither object nor null"),
        };
        if !self.is_extensible(&t)? && self.get_proto(&t)? != r {
            return self.proxy_err("getPrototypeOf", "non-extensible target has a different prototype");
        }
        Ok(r)
    }

    pub(crate) fn proxy_set_proto(&mut self, p: &ProxyData, proto: Option<Object>) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "setPrototypeOf")?;
        let Some(trap) = trap else { return self.set_proto(&t, proto) };
        let v = proto.clone().map_or(Value::Null, Value::Object);
        if !self.call_trap(trap, h, &[t.clone().into(), v])?.truthy() {
            return Ok(false);
        }
        if !self.is_extensible(&t)? && self.get_proto(&t)? != proto {
            return self.proxy_err("setPrototypeOf", "target is non-extensible");
        }
        Ok(true)
    }

    pub(crate) fn proxy_is_extensible(&mut self, p: &ProxyData) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "isExtensible")?;
        let Some(trap) = trap else { return self.is_extensible(&t) };
        let r = self.call_trap(trap, h, &[t.clone().into()])?.truthy();
        if r != self.is_extensible(&t)? {
            return self.proxy_err("isExtensible", "result does not match the target");
        }
        Ok(r)
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, p: &ProxyData) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(p, "preventExtensions")?;
        let Some(trap) = trap else { return self.prevent_extensions(&t) };
        let r = self.call_trap(trap, h, &[t.clone().into()])?.truthy();
        if r && self.is_extensible(&t)? {
            return self.proxy_err("preventExtensions", "target is still extensible");
        }
        Ok(r)
    }

    pub(crate) fn proxy_call(&mut self, p: &ProxyData, this: &Value, args: &[Value]) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(p, "apply")?;
        let Some(trap) = trap else { return self.call(&t.into(), this, args) };
        let arr = self.new_array(args.to_vec());
        self.call_trap(trap, h, &[t.into(), this.clone(), arr.into()])
    }

    pub(crate) fn proxy_construct(&mut self, p: &ProxyData, args: &[Value], new_target: &Object) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(p, "construct")?;
        let Some(trap) = trap else { return self.construct(&t, args, Some(new_target)) };
        let arr = self.new_array(args.to_vec());
        let r = self.call_trap(trap, h, &[t.into(), arr.into(), new_target.into()])?;
        if !r.is_object() {
            return self.proxy_err("construct", "trap returned a non-object");
        }
        Ok(r)
    }
}
