//! Host metadata hints, not authorization. The passive key sink is unchanged.
//! Never reads document text or stores/forwards input.
use windows::Win32::{
    System::{
        Com::CoTaskMemFree,
        Variant::{VARIANT, VT_I4, VT_UNKNOWN},
    },
    UI::TextServices::*,
};
use windows_core::{IUnknown, Interface, GUID};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeHint {
    Restricted,
    Unknown,
    /// An ordinary-text hint is not proof of a safe field or permission to learn.
    OrdinaryHint,
}

/// Conservative activation metadata, never an authorization. Only an
/// ordinary activated desktop thread is eligible for further checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivationHint {
    Restricted,
    Unknown,
    DesktopHint,
}

fn classify_activation(activation: Option<u32>, thread: Option<u32>) -> ActivationHint {
    if activation.is_some_and(|flags| flags & TF_TMAE_SECUREMODE != 0)
        || thread.is_some_and(|flags| flags & TF_TMF_SECUREMODE != 0)
    {
        return ActivationHint::Restricted;
    }
    // Unknown bits, COM-less, console, WOW16, UIElement-only and immersive
    // modes are not admitted to the current desktop candidate architecture.
    if activation.is_some_and(|flags| flags != 0) || thread != Some(TF_TMF_ACTIVATED) {
        return ActivationHint::Unknown;
    }
    ActivationHint::DesktopHint
}

/// Read activation metadata only. A DesktopHint does not prove that the
/// input desktop or focused field is safe, or authorize IPC or learning.
/// # Safety
/// Caller owns the current activated TSF apartment.
pub(crate) unsafe fn activation_hint(
    manager: &ITfThreadMgr,
    activation: Option<u32>,
) -> ActivationHint {
    let thread = manager
        .cast::<ITfThreadMgrEx>()
        .ok()
        .and_then(|manager| unsafe { manager.GetActiveFlags().ok() });
    classify_activation(activation, thread)
}

fn classify(scopes: &[InputScope]) -> ScopeHint {
    if scopes.is_empty() || scopes.len() > 32 {
        return ScopeHint::Unknown;
    }
    if scopes.iter().any(|s| {
        [
            IS_PASSWORD,
            IS_PRIVATE,
            IS_NUMERIC_PASSWORD,
            IS_NUMERIC_PIN,
            IS_ALPHANUMERIC_PIN,
            IS_ALPHANUMERIC_PIN_SET,
            IS_LOGINNAME,
        ]
        .contains(s)
    }) {
        return ScopeHint::Restricted;
    }
    if scopes.iter().all(|s| {
        [
            IS_DEFAULT,
            IS_TEXT,
            IS_CHAT,
            IS_CHAT_WITHOUT_EMOJI,
            IS_BOPOMOFO,
            IS_CHINESE_FULLWIDTH,
            IS_CHINESE_HALFWIDTH,
        ]
        .contains(s)
    }) {
        return ScopeHint::OrdinaryHint;
    }
    ScopeHint::Unknown
}

struct ScopeBuffer(*mut InputScope);
impl Drop for ScopeBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
        }
    }
}

/// # Safety
/// The VARIANT must be valid, owned by the caller, on the current COM apartment.
/// The host-provided COM interface must obey its ABI and allocator contract.
pub unsafe fn from_variant(value: &VARIANT) -> ScopeHint {
    if value.vt() != VT_UNKNOWN {
        return ScopeHint::Unknown;
    }
    let Ok(unknown) = IUnknown::try_from(value) else {
        return ScopeHint::Unknown;
    };
    let Ok(scope) = unknown.cast::<ITfInputScope>() else {
        return ScopeHint::Unknown;
    };
    let mut ptr = std::ptr::null_mut();
    let mut count = 0;
    let result = scope.GetInputScopes(&mut ptr, &mut count);
    let buffer = ScopeBuffer(ptr);
    if result.is_err() || count == 0 || count > 32 || buffer.0.is_null() {
        return ScopeHint::Unknown;
    }
    classify(std::slice::from_raw_parts(buffer.0, count as usize))
}

unsafe fn compartment(context: &ITfContext, guid: &GUID) -> Option<bool> {
    let manager: ITfCompartmentMgr = context.cast().ok()?;
    let value = manager.GetCompartment(guid).ok()?.GetValue().ok()?;
    if value.vt() != VT_I4 {
        return None;
    }
    Some(i32::try_from(&value).ok()? != 0)
}

/// Read metadata only within a granted edit session. No ordinary hint is
/// sufficient to enable input, IPC, logging or learning.
/// # Safety
/// Must be the active TSF apartment, valid granted read/write cookie, and
/// a range from the current focused context. Caller separately verifies
/// actual focus, secure desktop, activation flags and host permissions.
pub unsafe fn inspect(context: &ITfContext, range: &ITfRange, cookie: u32) -> ScopeHint {
    let Ok(status) = context.GetStatus() else {
        return ScopeHint::Unknown;
    };
    if status.dwDynamicFlags & (TF_SD_READONLY | TF_SD_LOADING) != 0
        || status.dwStaticFlags & TF_SS_TRANSITORY != 0
    {
        return ScopeHint::Restricted;
    }
    if compartment(context, &GUID_COMPARTMENT_KEYBOARD_DISABLED) == Some(true)
        || compartment(context, &GUID_COMPARTMENT_EMPTYCONTEXT) == Some(true)
    {
        return ScopeHint::Restricted;
    }
    if range.GetContext().ok().as_ref() != Some(context) {
        return ScopeHint::Unknown;
    }
    let Ok(prop) = context.GetAppProperty(&GUID_PROP_INPUTSCOPE) else {
        return ScopeHint::Unknown;
    };
    let Ok(value) = prop.GetValue(cookie, range) else {
        return ScopeHint::Unknown;
    };
    from_variant(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Foundation::{E_NOTIMPL, E_OUTOFMEMORY, E_POINTER},
        System::Com::CoTaskMemAlloc,
    };
    use windows_core::{implement, Error, Result, BSTR};

    #[implement(ITfInputScope)]
    struct Fixture(Vec<InputScope>);
    impl ITfInputScope_Impl for Fixture_Impl {
        fn GetInputScopes(&self, out: *mut *mut InputScope, count: *mut u32) -> Result<()> {
            if out.is_null() || count.is_null() {
                return Err(Error::from_hresult(E_POINTER));
            }
            unsafe {
                *out = std::ptr::null_mut();
                *count = 0;
                if self.0.is_empty() {
                    return Ok(());
                }
                let p = CoTaskMemAlloc(self.0.len() * std::mem::size_of::<InputScope>())
                    .cast::<InputScope>();
                if p.is_null() {
                    return Err(Error::from_hresult(E_OUTOFMEMORY));
                }
                std::ptr::copy_nonoverlapping(self.0.as_ptr(), p, self.0.len());
                *out = p;
                *count = self.0.len() as u32;
            }
            Ok(())
        }
        fn GetPhrase(&self, _: *mut *mut BSTR, _: *mut u32) -> Result<()> {
            Err(Error::from_hresult(E_NOTIMPL))
        }
        fn GetRegularExpression(&self) -> Result<BSTR> {
            Err(Error::from_hresult(E_NOTIMPL))
        }
        fn GetSRGS(&self) -> Result<BSTR> {
            Err(Error::from_hresult(E_NOTIMPL))
        }
        fn GetXML(&self) -> Result<BSTR> {
            Err(Error::from_hresult(E_NOTIMPL))
        }
    }

    #[test]
    fn com_scope_array_and_variant_types_are_conservative() {
        use ActivationHint::*;
        assert_eq!(
            classify_activation(Some(0), Some(TF_TMF_ACTIVATED)),
            DesktopHint
        );
        assert_eq!(
            classify_activation(None, Some(TF_TMF_ACTIVATED)),
            DesktopHint
        );
        for flags in [
            TF_TMF_ACTIVATED | TF_TMF_COMLESS,
            TF_TMF_ACTIVATED | TF_TMF_UIELEMENTENABLEDONLY,
            TF_TMF_ACTIVATED | TF_TMF_IMMERSIVEMODE,
            0,
        ] {
            assert_eq!(classify_activation(Some(0), Some(flags)), Unknown);
        }
        assert_eq!(classify_activation(Some(0), None), Unknown);
        assert_eq!(
            classify_activation(Some(TF_TMAE_SECUREMODE), None),
            Restricted
        );
        assert_eq!(
            classify_activation(None, Some(TF_TMF_SECUREMODE)),
            Restricted
        );
        assert_eq!(
            classify_activation(Some(TF_TMAE_COMLESS), Some(TF_TMF_ACTIVATED)),
            Unknown
        );
        for (scopes, expected) in [
            (vec![IS_TEXT], ScopeHint::OrdinaryHint),
            (vec![IS_DEFAULT, IS_PASSWORD], ScopeHint::Restricted),
            (vec![IS_PRIVATE], ScopeHint::Restricted),
            (vec![IS_NUMERIC_PIN], ScopeHint::Restricted),
            (vec![IS_ALPHANUMERIC_PIN_SET], ScopeHint::Restricted),
            (vec![IS_URL], ScopeHint::Unknown),
            (vec![], ScopeHint::Unknown),
            (vec![IS_TEXT; 33], ScopeHint::Unknown),
        ] {
            let scope: ITfInputScope = Fixture(scopes).into();
            let value = VARIANT::from(IUnknown::from(scope));
            assert_eq!(unsafe { from_variant(&value) }, expected);
        }
        assert_eq!(
            unsafe { from_variant(&VARIANT::from(1i32)) },
            ScopeHint::Unknown
        );
        assert_eq!(
            unsafe { from_variant(&VARIANT::default()) },
            ScopeHint::Unknown
        );
    }
}
