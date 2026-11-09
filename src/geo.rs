//! Where this machine is (CoreLocation on macOS, nothing elsewhere).

/// Where this machine is, via CoreLocation. `get` is the last fix, None until one arrives
/// or when the user denied access.
#[cfg(target_os = "macos")]
mod imp {
    use std::sync::{Arc, Mutex};
    use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained, runtime::ProtocolObject};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
    use objc2_core_location::{CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate};

    type Fix = Arc<Mutex<Option<(f64, f64)>>>;
    declare_class!(
        struct Delegate;
        unsafe impl ClassType for Delegate {
            type Super = NSObject;
            type Mutability = mutability::InteriorMutable;
            const NAME: &'static str = "MaserLocationDelegate";
        }
        impl DeclaredClass for Delegate { type Ivars = Fix; }
        unsafe impl Delegate {
            #[method_id(init)]
            fn init(this: objc2::rc::Allocated<Self>) -> Option<Retained<Self>> {
                let this = this.set_ivars(Fix::default());
                unsafe { msg_send_id![super(this), init] }
            }
        }
        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl CLLocationManagerDelegate for Delegate {
            #[method(locationManagerDidChangeAuthorization:)]
            unsafe fn did_change_authorization(&self, m: &CLLocationManager) {
                let st = unsafe { m.authorizationStatus() };
                if std::env::var_os("MASER_TRACE").is_some() { eprintln!("geo: authorization {}", st.0); }
                if st == CLAuthorizationStatus::kCLAuthorizationStatusNotDetermined { unsafe { m.requestWhenInUseAuthorization() } } else { unsafe { m.startUpdatingLocation() } }
            }
            #[method(locationManager:didUpdateLocations:)]
            unsafe fn did_update(&self, _m: &CLLocationManager, locs: &NSArray<CLLocation>) {
                if let Some(l) = locs.lastObject() {
                    let c = unsafe { l.coordinate() };
                    *self.ivars().lock().unwrap() = Some((c.latitude, c.longitude));
                }
            }
        }
    );

    pub struct Geo { manager: Retained<CLLocationManager>, _delegate: Retained<Delegate>, fix: Fix }
    impl Geo {
        /// Main thread only (callbacks come through the run loop): called from the UI.
        pub fn start() -> Self {
            let delegate: Retained<Delegate> = unsafe { msg_send_id![Delegate::alloc(), init] };
            let fix = delegate.ivars().clone();
            let manager = unsafe { CLLocationManager::new() };
            // The delegate's authorization callback asks for permission and starts updates.
            unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            Geo { manager, _delegate: delegate, fix }
        }
        pub fn get(&self) -> Option<(f64, f64)> {
            let _ = &self.manager;
            *self.fix.lock().unwrap()
        }
    }
}
#[cfg(not(target_os = "macos"))]
mod imp {
    pub struct Geo;
    impl Geo { pub fn start() -> Self { Geo } pub fn get(&self) -> Option<(f64, f64)> { None } }
}

pub(crate) use imp::Geo;
