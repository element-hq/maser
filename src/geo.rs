//! Where this machine is: CoreLocation on macOS, GeoClue on Linux, Windows.Devices.Geolocation
//! on Windows. Without a fix (none yet, refused, or no service) the picker stays where it opened
//! and the user pans the map to the spot.

/// Where this machine is, via CoreLocation. `get` is the last fix, None until one arrives
/// or when the user denied access.
#[cfg(target_os = "macos")]
mod imp {
    use objc2::{
        ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained,
        runtime::ProtocolObject,
    };
    use objc2_core_location::{
        CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate,
    };
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
    use std::sync::{Arc, Mutex};

    type Fix = Arc<Mutex<Option<(f64, f64)>>>;
    declare_class!(
        struct Delegate;
        unsafe impl ClassType for Delegate {
            type Super = NSObject;
            type Mutability = mutability::InteriorMutable;
            const NAME: &'static str = "MaserLocationDelegate";
        }
        impl DeclaredClass for Delegate {
            type Ivars = Fix;
        }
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
                if std::env::var_os("MASER_TRACE").is_some() {
                    eprintln!("geo: authorization {}", st.0);
                }
                if st == CLAuthorizationStatus::kCLAuthorizationStatusNotDetermined {
                    unsafe { m.requestWhenInUseAuthorization() }
                } else {
                    unsafe { m.startUpdatingLocation() }
                }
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

    pub struct Geo {
        manager: Retained<CLLocationManager>,
        _delegate: Retained<Delegate>,
        fix: Fix,
    }
    impl Geo {
        /// Main thread only (callbacks come through the run loop): called from the UI.
        pub fn start() -> Self {
            let delegate: Retained<Delegate> = unsafe { msg_send_id![Delegate::alloc(), init] };
            let fix = delegate.ivars().clone();
            let manager = unsafe { CLLocationManager::new() };
            // The delegate's authorization callback asks for permission and starts updates.
            unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            Geo {
                manager,
                _delegate: delegate,
                fix,
            }
        }
        pub fn get(&self) -> Option<(f64, f64)> {
            let _ = &self.manager;
            *self.fix.lock().unwrap()
        }
    }
}
/// A fix kept up to date by `watch` on its own thread (which ends at the first error, e.g. no
/// location service or no permission).
/// ponytail: Linux and Windows are compiled but have never been run; nothing stops the watch.
#[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
mod imp {
    use std::sync::{Arc, Mutex};
    type Fix = Arc<Mutex<Option<(f64, f64)>>>;

    pub struct Geo(Fix);
    impl Geo {
        pub fn start() -> Self {
            let fix = Fix::default();
            let out = fix.clone();
            std::thread::spawn(move || {
                if let Err(e) = watch(&out)
                    && std::env::var_os("MASER_TRACE").is_some()
                {
                    eprintln!("geo: {e}");
                }
            });
            Geo(fix)
        }
        pub fn get(&self) -> Option<(f64, f64)> {
            *self.0.lock().unwrap()
        }
    }

    /// GeoClue2: a client on the system bus, whose LocationUpdated signal names each new fix.
    #[cfg(target_os = "linux")]
    fn watch(fix: &Fix) -> zbus::Result<()> {
        use zbus::{
            blocking::{Connection, Proxy},
            zvariant::OwnedObjectPath,
        };
        const DEST: &str = "org.freedesktop.GeoClue2";
        let bus = Connection::system()?;
        let client: OwnedObjectPath = Proxy::new(
            &bus,
            DEST,
            "/org/freedesktop/GeoClue2/Manager",
            "org.freedesktop.GeoClue2.Manager",
        )?
        .call("GetClient", &())?;
        let client = Proxy::new(&bus, DEST, client, "org.freedesktop.GeoClue2.Client")?;
        client.set_property("DesktopId", "maser")?;
        let updates = client.receive_signal("LocationUpdated")?;
        client.call::<_, _, ()>("Start", &())?;
        for msg in updates {
            let (_old, new): (OwnedObjectPath, OwnedObjectPath) = msg.body().deserialize()?;
            let at = Proxy::new(&bus, DEST, new, "org.freedesktop.GeoClue2.Location")?;
            *fix.lock().unwrap() =
                Some((at.get_property("Latitude")?, at.get_property("Longitude")?));
        }
        Ok(())
    }

    /// Windows asks the user itself (Settings > Privacy > Location covers desktop apps).
    #[cfg(windows)]
    fn watch(fix: &Fix) -> windows::core::Result<()> {
        let locator = windows::Devices::Geolocation::Geolocator::new()?;
        loop {
            let at = locator
                .GetGeopositionAsync()?
                .get()?
                .Coordinate()?
                .Point()?
                .Position()?;
            *fix.lock().unwrap() = Some((at.Latitude, at.Longitude));
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn watch(_: &Fix) -> Result<(), String> {
        Err("no location service on this platform".into())
    }
}

/// In a browser: its own geolocation (which asks the user), each new fix as it comes.
#[cfg(target_arch = "wasm32")]
mod imp {
    use std::{cell::Cell, rc::Rc};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = "export function watch_fix(f) {
        navigator.geolocation?.watchPosition(
            p => f(p.coords.latitude, p.coords.longitude),
            e => console.warn('geo: ' + e.message),
            { enableHighAccuracy: true })
    }")]
    extern "C" {
        fn watch_fix(f: &Closure<dyn FnMut(f64, f64)>);
    }

    pub struct Geo(Rc<Cell<Option<(f64, f64)>>>);
    impl Geo {
        pub fn start() -> Self {
            let fix = Rc::new(Cell::new(None));
            let out = fix.clone();
            let f = Closure::new(move |lat, lon| out.set(Some((lat, lon))));
            watch_fix(&f);
            f.forget(); // (the watch goes on for as long as the page does)
            Geo(fix)
        }
        pub fn get(&self) -> Option<(f64, f64)> {
            self.0.get()
        }
    }
}

pub(crate) use imp::Geo;
