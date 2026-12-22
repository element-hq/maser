//! What carries an account's hadron rooms (MLS rooms held by their members' devices, not by a
//! server): its Matrix homeserver's to-device messages, with or without a direct route between
//! devices (iroh) beside them, or Katzenpost's Pigeonhole storage in the homeserver's place.
//! Chosen at login and kept beside the session (`transport.json`). The SDK's side of it is
//! `docs/hadron/TRANSPORTS.md` in ../matrix-rust-sdk-hadron.

use super::*;

/// The homeserver of an account that has none (its transport stands in for one): nothing
/// listens there, so what the transport does not answer fails at once.
pub(crate) const NOWHERE: &str = "http://127.0.0.1:9";

/// Whether this build can open a direct route, and whether it can reach a mixnet: both are
/// native only, and Pigeonhole is a feature of its own (what it links is AGPL-3.0-only).
pub(crate) const IROH: bool = cfg!(all(feature = "iroh", not(target_arch = "wasm32")));
pub(crate) const PIGEONHOLE: bool = cfg!(all(feature = "pigeonhole", not(target_arch = "wasm32")));

/// A direct route between devices, beside the homeserver or the mixnet: the members of our
/// rooms learn this device's address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Iroh {
    #[default]
    Off,
    /// Devices that have met find each other on the local network (mDNS).
    Lan,
    /// And through n0's public relays and address lookup, so across NATs.
    Relay,
}

/// A katzenqt1 group on the mixnet's Pigeonhole storage, reached through a Katzenpost client
/// daemon.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pigeonhole {
    /// The daemon's socket path, or `host:port`.
    pub(crate) daemon: String,
    /// Our name for the group (its members need not agree).
    pub(crate) group: String,
    /// Found the group, instead of asking one of its members for a place in it.
    pub(crate) found: bool,
    /// The transport carries rooms itself: each a group of its own, with no MLS. `group` then
    /// holds only our own devices, and each user we know is met in a group of the two of us
    /// (`Live::contact`).
    #[serde(default)]
    pub(crate) rooms: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Transport {
    /// Whether the account has hadron rooms at all. Off unless chosen: an account without
    /// takes no part in them (and makes no hadron identity when its recovery is set up).
    #[serde(default)]
    pub(crate) hadron: bool,
    #[serde(default)]
    pub(crate) iroh: Iroh,
    /// `None`: Matrix (the homeserver's to-device messages).
    #[serde(default)]
    pub(crate) pigeonhole: Option<Pigeonhole>,
}

impl Transport {
    /// Whether hadron is on: chosen, or all there is (an account with no homeserver).
    pub(crate) fn on(&self) -> bool {
        self.hadron || self.pigeonhole.is_some()
    }

    /// An account's, as saved (Matrix alone, without hadron, if never). `MASER_HADRON=on|off`
    /// and `MASER_IROH=off|lan|relay` override it, for tests.
    pub(crate) fn load(dir: &std::path::Path) -> Transport {
        let mut t: Transport = files::read(&dir.join("transport.json"))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(iroh) = crate::env::var("MASER_IROH")
            .ok()
            .and_then(|v| serde_json::from_value(v.into()).ok())
        {
            t.iroh = iroh;
        }
        if let Ok(v) = crate::env::var("MASER_HADRON") {
            t.hadron = v == "on";
        }
        t
    }

    pub(crate) fn save(&self, dir: &std::path::Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            files::write(&dir.join("transport.json"), &bytes);
        }
    }
}

/// What the view holds of transports.
#[derive(Default)]
pub(crate) struct Form {
    /// The login form's choice.
    pub(crate) login: Transport,
    /// Accounts waiting for a place in their mixnet group, and the code to hand one of its
    /// members once there is one.
    pub(crate) vouchers: HashMap<OwnedUserId, Option<String>>,
    /// Accounts with hadron on whose device here cannot take part yet (it holds no leaf of the
    /// user's): whether the account has recovery set up (so the key is what is wanted), and
    /// the key being typed, and what came of the last.
    pub(crate) unready: HashMap<OwnedUserId, bool>,
    pub(crate) key: String,
    pub(crate) took: String,
    /// Recovery keys just made (or why one could not be), by account.
    pub(crate) keys: HashMap<OwnedUserId, anyhow_lite::Result<String>>,
    /// Accounts whose invisible chats are in a key agreement this build does not have: which.
    pub(crate) foreign: HashMap<OwnedUserId, String>,
    /// Whose was made last, until the settings have scrolled to it.
    pub(crate) fresh: Option<OwnedUserId>,
    /// A code being typed, to admit its device, and what came of the last.
    pub(crate) admit: String,
    pub(crate) admitted: String,
    /// Codes minted for someone to add us as a contact with (or why one could not be), by
    /// account; one being typed, to add whose it is, and what came of the last.
    pub(crate) codes: HashMap<OwnedUserId, anyhow_lite::Result<String>>,
    pub(crate) contact: String,
    pub(crate) contacted: String,
}

/// Whether an account has hadron rooms. True if it was changed.
pub(crate) fn hadron(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let was = *on;
    toggle(
        ui,
        on,
        tr("Invisible chats (Hadron)"),
        tr(
            "Rooms kept only on their members' devices, which no server sees. Experimental. \
             Switching them off takes effect when maser next starts.",
        ),
    );
    was != *on
}

/// The choice of a direct route. True if it was changed.
pub(crate) fn route(ui: &mut egui::Ui, iroh: &mut Iroh) -> bool {
    let was = *iroh;
    field_label(ui, tr("Direct route between devices (iroh)"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = SPACE_6X;
        radio(ui, iroh, Iroh::Off, tr("Off"));
        radio(ui, iroh, Iroh::Lan, tr("Local network"));
        radio(ui, iroh, Iroh::Relay, tr("With relays"));
    });
    was != *iroh
}

/// The session of an account with no homeserver: a user id of its own choosing and a new device.
pub(crate) fn session(user: &str) -> anyhow_lite::Result<MatrixSession> {
    let user_id = matrix_sdk::ruma::UserId::parse(user.trim())
        .map_err(|_| tr("A user id looks like @name:domain").to_owned())?;
    Ok(MatrixSession {
        meta: matrix_sdk::SessionMeta {
            user_id,
            device_id: matrix_sdk::ruma::DeviceId::new(),
        },
        tokens: matrix_sdk::SessionTokens {
            access_token: "pigeonhole".to_owned(),
            refresh_token: None,
        },
    })
}

/// An account's transports as connected.
#[derive(Clone, Default)]
pub(crate) struct Live {
    pub(crate) config: Transport,
    /// Hadron's traffic has been started in this run (`start`).
    pub(crate) started: bool,
    #[cfg(all(feature = "pigeonhole", not(target_arch = "wasm32")))]
    pub(crate) pigeonhole: Option<Arc<matrix_sdk_portable_pigeonhole::PigeonholeTransport>>,
}

impl Live {
    /// Whether a homeserver is synced with at all.
    pub(crate) fn syncs(&self) -> bool {
        self.config.pigeonhole.is_none()
    }

    /// While we wait for a place in the mixnet's group: the code to hand one of its members
    /// (`None` until it is minted, which takes the mixnet a round trip or two). `Err` once in.
    pub(crate) async fn voucher(&self) -> Result<Option<String>, ()> {
        #[cfg(all(feature = "pigeonhole", not(target_arch = "wasm32")))]
        if let Some(p) = &self.pigeonhole
            && !p.joined().await
        {
            return Ok(p.voucher().await.ok().flatten());
        }
        Err(())
    }

    /// Give the device whose code this is a place in our group.
    pub(crate) async fn admit(&self, code: &str) -> anyhow_lite::Result<()> {
        #[cfg(all(feature = "pigeonhole", not(target_arch = "wasm32")))]
        if let Some(p) = &self.pigeonhole {
            return p.invite(code.trim()).await.map_err(|e| e.to_string());
        }
        let _ = code;
        Err(tr("This account is not on a mixnet").to_owned())
    }

    /// Meet another user (a mixnet whose rooms are groups of their own): with no code, mint
    /// one for them to add us with, which takes the mixnet a round trip or two; with theirs,
    /// make the group of the two of us. Our keys, and invitations to rooms, pass there.
    pub(crate) async fn contact(&self, code: Option<&str>) -> anyhow_lite::Result<String> {
        #[cfg(all(feature = "pigeonhole", not(target_arch = "wasm32")))]
        if let Some(p) = &self.pigeonhole {
            return match code {
                None => p.contact_voucher().await,
                Some(code) => p.contact_add(code).await.map(|()| String::new()),
            }
            .map_err(|e| e.to_string());
        }
        let _ = code;
        Err(tr("This account is not on a mixnet").to_owned())
    }
}

/// The key agreement this build's MLS groups use (the `pq` feature: the two do not interoperate).
pub(crate) const KEY_AGREEMENT: &str = if cfg!(feature = "pq") {
    "X-Wing"
} else {
    "X25519"
};

/// The key agreement the account's invisible chats are in (as its account data says), where
/// that is not this build's: none of them can be taken up here.
pub(crate) async fn foreign(client: &Client) -> Option<String> {
    use matrix_sdk::photon::Photon;
    let suites = client.photon().account_suites().await.ok()?;
    if suites.is_empty() || suites.contains(&Photon::SUITE) {
        return None;
    }
    let name = |suite: &u16| match suite {
        1 => "X25519".to_owned(),
        0x4D => "X-Wing".to_owned(),
        other => format!("MLS ciphersuite {other:#x}"),
    };
    Some(suites.iter().map(name).collect::<Vec<_>>().join(", "))
}

/// What to tell the user of such an account.
pub(crate) fn mismatch(theirs: &str) -> String {
    tf!(
        "This account's invisible chats use {theirs} key agreement, and this build of maser \
         only has {ours}: they will not appear here, and ones made here will not appear on your \
         other devices.",
        theirs,
        ours = KEY_AGREEMENT
    )
}

/// Start an account's hadron traffic over what it was logged in on. Before anything else is
/// asked of the client: a transport in the homeserver's place takes its first key upload.
pub(crate) async fn connect(client: &Client, dir: &std::path::Path) -> anyhow_lite::Result<Live> {
    let config = Transport::load(dir);
    #[allow(unused_mut)]
    let mut live = Live {
        config: config.clone(),
        ..Default::default()
    };
    if !config.on() {
        client.set_photon_off(true);
        return Ok(live);
    }
    live.started = true;
    if let Some(p) = &config.pigeonhole {
        #[cfg(all(feature = "pigeonhole", not(target_arch = "wasm32")))]
        {
            use matrix_sdk_portable_pigeonhole as kp;
            let device = client.device_id().map(|d| d.to_string());
            let config = kp::Config {
                state: dir.join("pigeonhole"),
                name: device.unwrap_or_default(),
                group: p.group.clone(),
                found: p.found,
                // (The rate the mixnet has its clients send at.)
                reads: None,
                rooms: p.rooms,
            };
            let transport = kp::connect(client, &p.daemon, config).await.map_err(|e| {
                tf!(
                    "No Katzenpost client daemon at {daemon} ({e})",
                    daemon = p.daemon,
                    e
                )
            })?;
            live.pigeonhole = Some(transport);
            // Rooms with no MLS want only an identity to sign events with (no recovery, no
            // KeyPackages), so a first device makes its own.
            // ponytail: a second device has no way to that identity yet (nor has the SDK).
            if p.rooms && p.found {
                let enc = client.encryption();
                if let Err(e) = enc.bootstrap_cross_signing_if_needed(None).await {
                    note(&format!("pigeonhole: no cross-signing identity: {e}"));
                }
            }
        }
        #[cfg(not(all(feature = "pigeonhole", not(target_arch = "wasm32"))))]
        {
            let _ = p;
            return Err(tr("This build of maser has no Pigeonhole transport").to_owned());
        }
    }
    start(client, &config);
    Ok(live)
}

/// Whether the account's device here can take part in hadron rooms, told to the view (which
/// asks for what is missing: recovery set up, or the recovery key).
pub(crate) async fn check(client: &Client, ui: &UiSender) {
    let Some(me) = client.user_id().map(ToOwned::to_owned) else {
        return;
    };
    let enc = client.encryption();
    enc.wait_for_e2ee_initialization_tasks().await;
    let ready = client.photon().ready().await;
    let recovery = enc.secret_storage().is_enabled().await.unwrap_or(false);
    note(&format!(
        "hadron: {me} ready {ready}, recovery set up {recovery}"
    ));
    ui.send(move |m| {
        match ready {
            true => m.hadron.unready.remove(&me),
            false => m.hadron.unready.insert(me, recovery),
        };
    });
}

/// Hadron's traffic for an account that has it on: at launch, or once it is switched on.
pub(crate) fn start(client: &Client, config: &Transport) {
    client.set_photon_off(false);
    // (Its handlers: invites, Welcomes and events arrive as to-device messages.)
    let _ = client.photon();
    // Off the launch: opening the route tells the members of our rooms where we are, which
    // is a request (and with relays, a wait to be online). Until it is open everything goes by
    // the server, or the mixnet, as it does without one.
    #[cfg(all(feature = "iroh", not(target_arch = "wasm32")))]
    if config.iroh != Iroh::Off {
        let (client, relay) = (client.clone(), config.iroh == Iroh::Relay);
        crate::spawn(async move {
            match matrix_sdk_portable_iroh::connect(&client, relay).await {
                Ok(id) => note(&format!("iroh: a direct route is open, endpoint {id}")),
                Err(e) => note(&format!("iroh: no direct route: {e}")),
            }
        });
    }
    // Every minute: publish KeyPackages (what others invite us with), save our rooms for our
    // other devices, and tell each room's members how far we have got, so that whoever is
    // behind asks. Until the client is gone (logged out).
    let weak = client.downgrade();
    crate::spawn(async move {
        // (Once syncing has had a moment to start.)
        crate::sleep(Duration::from_secs(5)).await;
        loop {
            let Some(client) = weak.get() else { return };
            client
                .encryption()
                .wait_for_e2ee_initialization_tasks()
                .await;
            if let Err(e) = client.photon().resync().await
                && crate::env::var_os("MASER_TRACE").is_some()
            {
                eprintln!("hadron: resync: {e}");
            }
            drop(client);
            crate::sleep(Duration::from_secs(60)).await;
        }
    });
}

/// A user's first device on a transport with no homeserver: a cross-signing identity, secret
/// storage and the succession key in it (without which the user's leaf goes into no room), and
/// KeyPackages. Returns the recovery key, which is what a second device is let in with.
/// (With a homeserver `Recovery::enable` does all of it, and a key backup, which is the
/// server's.)
pub(crate) async fn set_up(client: &Client) -> anyhow_lite::Result<String> {
    let enc = client.encryption();
    enc.bootstrap_cross_signing_if_needed(None)
        .await
        .map_err(|e| e.to_string())?;
    let store = enc
        .secret_storage()
        .create_secret_store()
        .await
        .map_err(|e| e.to_string())?;
    client.photon().store_succession_key(&store).await;
    client
        .photon()
        .top_up_key_packages()
        .await
        .map_err(|e| e.to_string())?;
    Ok(store.secret_storage_key())
}

/// A later device on such a transport, given the recovery key: the user's secrets, then its
/// rooms (a device of ours lets it in, or it takes our leaf over).
pub(crate) async fn recover(client: &Client, key: &str) -> anyhow_lite::Result<()> {
    let store = client
        .encryption()
        .secret_storage()
        .open_secret_store(key)
        .await
        .map_err(|e| e.to_string())?;
    store.import_secrets().await.map_err(|e| e.to_string())?;
    client.photon().recover_with(&store, false).await;
    Ok(())
}

/// After the recovery key is given: an account whose recovery another client set up has no
/// succession key in it (so its leaf goes into no room), and one is made and put there now.
pub(crate) async fn pin(client: &Client, key: &str) {
    let Ok(store) = client
        .encryption()
        .secret_storage()
        .open_secret_store(key)
        .await
    else {
        return;
    };
    if let Ok(None) = store
        .get_secret(matrix_sdk::photon::Photon::SUCCESSION_SECRET)
        .await
    {
        client.photon().store_succession_key(&store).await;
    }
}

/// A hadron room, with those invited: made on this device, with no server asked.
pub(crate) async fn create_room(
    client: &Client,
    name: Option<&str>,
    invite: &[OwnedUserId],
) -> anyhow_lite::Result<OwnedRoomId> {
    let id = client
        .photon()
        .create_room(name)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(room) = client.get_room(&id) {
        for user in invite {
            // (The room is there either way: one who could not be invited can be again.)
            if let Err(e) = room.invite_user_by_id(user).await {
                note(&format!("hadron: could not invite {user}: {e}"));
            }
        }
    }
    Ok(id)
}
