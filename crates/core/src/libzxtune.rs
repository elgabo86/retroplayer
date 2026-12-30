//! Pont FFI vers `libretrozxtune.so` (zxtune compilé + shim C maison).
//!
//! zxtune n'expose pas d'API C publique sur Linux desktop : le shim de
//! `zxtune-lib/` ouvre un module, annonce durée/attributs et rend des trames
//! PCM à la demande. Le moteur reste vivant entre les appels → le driver émulé
//! boucle naturellement (SPC, PSF, USF, NSF…), exactement comme zxtune-qt ;
//! `Seek` passe par `Renderer::SetPosition` de zxtune.
//!
//! Chargement à l'exécution (`dlopen`) : le binaire RetroPlayer n'a pas de
//! dépendance de link vers zxtune et peut être compilé sans ses en-têtes.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;

#[repr(C)]
struct ZxModule {
    _private: [u8; 0],
}

#[repr(C)]
struct ZxPlayer {
    _private: [u8; 0],
}

extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *mut c_char;
}

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;

type OpenFile = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut ZxModule;
type ErrorStr = unsafe extern "C" fn() -> *const c_char;
type FreeStr = unsafe extern "C" fn(*mut c_char);
type ModuleFree = unsafe extern "C" fn(*mut ZxModule);
type ModuleDuration = unsafe extern "C" fn(*const ZxModule) -> i64;
type ModuleProperty = unsafe extern "C" fn(*const ZxModule, *const c_char) -> *mut c_char;
type PlayerNew = unsafe extern "C" fn(*const ZxModule, u32) -> *mut ZxPlayer;
type PlayerFree = unsafe extern "C" fn(*mut ZxPlayer);
type PlayerRender = unsafe extern "C" fn(*mut ZxPlayer, c_int, *mut i16) -> c_int;
type PlayerSeek = unsafe extern "C" fn(*mut ZxPlayer, i64);
type PlayerSetLooped = unsafe extern "C" fn(*mut ZxPlayer, c_int);
type PlayerSetChannelsMask = unsafe extern "C" fn(*mut ZxPlayer, u64);
type PlayerSetInt = unsafe extern "C" fn(*mut ZxPlayer, *const c_char, i64);

struct Api {
    _lib: *mut c_void,
    error: ErrorStr,
    free_str: FreeStr,
    open_file: OpenFile,
    module_free: ModuleFree,
    module_duration_ms: ModuleDuration,
    module_loop_duration_ms: ModuleDuration,
    module_property: ModuleProperty,
    player_new: PlayerNew,
    player_free: PlayerFree,
    player_render: PlayerRender,
    player_seek: PlayerSeek,
    player_set_looped: PlayerSetLooped,
    player_set_channels_mask: PlayerSetChannelsMask,
    player_set_int: PlayerSetInt,
}

// dlopen reste ouvert pour toute la vie du processus ; les pointeurs de
// fonctions sont immuables. Le shim protège ses objets par un mutex interne.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn load_symbol(handle: *mut c_void, name: &str) -> Result<*mut c_void, String> {
    let cname = CString::new(name).map_err(|e| e.to_string())?;
    unsafe {
        let sym = dlsym(handle, cname.as_ptr());
        if sym.is_null() {
            let err = dlerror();
            let msg = if err.is_null() {
                format!("symbole {name} absent")
            } else {
                CStr::from_ptr(err).to_string_lossy().into_owned()
            };
            return Err(msg);
        }
        Ok(sym)
    }
}

fn library_candidates() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("RETROPLAYER_ZXTUNE_LIB") {
        out.push(p);
    }
    out.push(
        crate::util::cache_root()
            .join("bin")
            .join("libretrozxtune.so")
            .display()
            .to_string(),
    );
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..4 {
            let Some(d) = dir else { break };
            out.push(d.join("libretrozxtune.so").display().to_string());
            out.push(
                d.join("lib")
                    .join("libretrozxtune.so")
                    .display()
                    .to_string(),
            );
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    for dir in ["/usr/lib64", "/usr/lib", "/usr/local/lib"] {
        out.push(format!("{dir}/libretrozxtune.so"));
    }
    out.push("libretrozxtune.so".into());
    out
}

fn open_library() -> Result<*mut c_void, String> {
    let mut errs = Vec::new();
    for cand in library_candidates() {
        let Ok(cpath) = CString::new(cand.clone()) else {
            continue;
        };
        unsafe {
            let h = dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL);
            if !h.is_null() {
                return Ok(h);
            }
            let e = dlerror();
            if !e.is_null() {
                errs.push(format!("{cand}: {}", CStr::from_ptr(e).to_string_lossy()));
            } else {
                errs.push(cand);
            }
        }
    }
    Err(format!(
        "libretrozxtune.so introuvable ({})",
        errs.join(" ; ")
    ))
}

fn api() -> Result<&'static Api, String> {
    let res = API.get_or_init(|| {
        let handle = open_library()?;
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let p = load_symbol(handle, $name)?;
                unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
            }};
        }
        let api = Api {
            _lib: handle,
            error: sym!("zx_error", ErrorStr),
            free_str: sym!("zx_free", FreeStr),
            open_file: sym!("zx_open_file", OpenFile),
            module_free: sym!("zx_module_free", ModuleFree),
            module_duration_ms: sym!("zx_module_duration_ms", ModuleDuration),
            module_loop_duration_ms: sym!("zx_module_loop_duration_ms", ModuleDuration),
            module_property: sym!("zx_module_property", ModuleProperty),
            player_new: sym!("zx_player_new", PlayerNew),
            player_free: sym!("zx_player_free", PlayerFree),
            player_render: sym!("zx_player_render", PlayerRender),
            player_seek: sym!("zx_player_seek", PlayerSeek),
            player_set_looped: sym!("zx_player_set_looped", PlayerSetLooped),
            player_set_channels_mask: sym!("zx_player_set_channels_mask", PlayerSetChannelsMask),
            player_set_int: sym!("zx_player_set_int", PlayerSetInt),
        };
        Ok(api)
    });
    match res {
        Ok(api) => Ok(api),
        Err(e) => Err(e.clone()),
    }
}

fn last_error(api: &Api) -> String {
    let msg = unsafe {
        let p = (api.error)();
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    };
    if msg.is_empty() {
        "erreur zxtune inconnue".into()
    } else {
        msg
    }
}

/// Module zxtune ouvert (métadonnées + créateur de renderers).
pub struct Module {
    api: &'static Api,
    ptr: *mut ZxModule,
}

unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Module {
    /// Ouvre un fichier ; `subsong` > 1 passe par le sous-chemin multitrack
    /// `#N` (même convention que l'ancien `fichier?#N`). Les formats
    /// multitrack (GBS, NSF…) refusent le sous-chemin vide même pour la piste 1
    /// alors que les monomodules (SPC, PSF, USF) refusent `#1` : on essaie le
    /// chemin simple pour `subsong == 1`, puis `#1` en repli (cas GBS).
    pub fn open(path: &Path, subsong: u32) -> Result<Self, String> {
        let api = api()?;
        let cpath = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "chemin contient un NUL".to_string())?;
        let try_open = |sub: &str| -> Result<Self, String> {
            let csub = CString::new(sub).map_err(|e| e.to_string())?;
            let ptr = unsafe { (api.open_file)(cpath.as_ptr(), csub.as_ptr()) };
            if ptr.is_null() {
                Err(last_error(api))
            } else {
                Ok(Self { api, ptr })
            }
        };
        if subsong <= 1 {
            match try_open("") {
                Ok(m) => Ok(m),
                Err(e) => try_open("#1").map_err(|_| e),
            }
        } else {
            try_open(&format!("#{subsong}"))
        }
    }

    pub fn duration_ms(&self) -> i64 {
        unsafe { (self.api.module_duration_ms)(self.ptr) }
    }

    pub fn loop_duration_ms(&self) -> i64 {
        unsafe { (self.api.module_loop_duration_ms)(self.ptr) }
    }

    /// Noms des canaux audio (attribut zxtune `ChannelsNames`, un par ligne).
    /// Vide si le format/lecteur ne gère pas le masque de canaux.
    pub fn channels(&self) -> Vec<String> {
        self.property("ChannelsNames")
            .map(|s| {
                s.lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn property(&self, name: &str) -> Option<String> {
        let cname = CString::new(name).ok()?;
        unsafe {
            let p = (self.api.module_property)(self.ptr, cname.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free_str)(p);
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        unsafe { (self.api.module_free)(self.ptr) };
    }
}

/// Renderer PCM stéréo (16 bits entrelacés), flux continu sans fin en mode
/// boucle. Toutes ses méthodes sont sérialisées par le mutex du shim.
pub struct Player {
    api: &'static Api,
    ptr: *mut ZxPlayer,
}

unsafe impl Send for Player {}
unsafe impl Sync for Player {}

impl Player {
    pub fn new(module: &Module, rate: u32) -> Result<Self, String> {
        let api = api()?;
        let ptr = unsafe { (api.player_new)(module.ptr, rate) };
        if ptr.is_null() {
            return Err(last_error(api));
        }
        Ok(Self { api, ptr })
    }

    /// Rend jusqu'à `out.len()/2` trames (stéréo). `0` = fin du morceau (ne
    /// survient pas en mode boucle). Renvoie le nombre de trames écrites.
    pub fn render(&self, out: &mut [i16]) -> Result<usize, String> {
        debug_assert!(out.len() % 2 == 0);
        let frames = (out.len() / 2) as c_int;
        let n = unsafe { (self.api.player_render)(self.ptr, frames, out.as_mut_ptr()) };
        if n < 0 {
            Err(last_error(self.api))
        } else {
            Ok(n as usize)
        }
    }

    pub fn seek_ms(&self, ms: i64) {
        unsafe { (self.api.player_seek)(self.ptr, ms.max(0)) };
    }

    pub fn set_looped(&self, on: bool) {
        unsafe { (self.api.player_set_looped)(self.ptr, on as c_int) };
    }

    /// Coupe les canaux dont le bit est à 1 dans `mask` (bit 0 = premier canal
    /// de `Module::channels()`). Appliqué au tick suivant, lecture en cours incluse.
    pub fn set_channels_mask(&self, mask: u64) {
        unsafe { (self.api.player_set_channels_mask)(self.ptr, mask) };
    }

    pub fn set_int(&self, key: &str, val: i64) {
        if let Ok(ckey) = CString::new(key) {
            unsafe { (self.api.player_set_int)(self.ptr, ckey.as_ptr(), val) };
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { (self.api.player_free)(self.ptr) };
    }
}
