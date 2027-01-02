//! Where the app is, and a new one checked and put there. All of it waits
//! on the disk and on macOS's own programs: never on the UI's thread.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::{Error, Result, Version};

/// Signed by our team's Developer ID, and notarised by Apple.
const OURS: &str = "notarized and anchor apple generic \
     and certificate leaf[field.1.2.840.113635.100.6.1.13] \
     and certificate leaf[subject.OU] = \"Z9AK4CUVYU\"";
/// The app's own name to macOS.
const NAMED: &str = "identifier \"dev.sequelizer.app\"";

/// Where the new one waits, beside the app: on the same disk, so putting it
/// in place is a rename. Hidden, and gone once it is done.
const BESIDE: &str = ".sequelizer-update";

/// Where the app that runs is, once it is known that a new one can be put
/// there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    app: PathBuf,
}

/// A new version, checked, waiting beside the app.
#[derive(Debug)]
pub struct Laid {
    app: PathBuf,
    beside: PathBuf,
}

impl Place {
    /// The place of the app that runs, or why it can't be changed there.
    pub fn here() -> Result<Self> {
        let program = std::env::current_exe().map_err(Error::Unplaced)?;
        Self::of(&program)
    }

    /// The place of the app whose program is `program`.
    pub fn of(program: &Path) -> Result<Self> {
        let app = program
            .ancestors()
            .nth(3)
            .filter(|app| app.extension() == Some(OsStr::new("app")))
            .ok_or_else(|| Error::NoPlace("This copy wasn’t installed from a download.".into()))?;
        let place = Self {
            app: app.to_owned(), // kept: it is where the new one goes
        };
        // macOS runs an app that was never moved from where it was
        // downloaded, or from its image, from a place nobody can write.
        let moved = !app.starts_with("/Volumes") && !program_is_translocated(app);
        if moved && place.clear().and_then(|()| place.make()).is_ok() {
            place.clear().map_err(Error::Unplaced)?;
            return Ok(place);
        }
        Err(Error::NoPlace(if moved {
            "This account can’t change the folder Sequelizer is in.".into()
        } else {
            "Drag Sequelizer into Applications first, and open it from there.".into()
        }))
    }

    fn beside(&self) -> PathBuf {
        self.app.with_file_name(BESIDE)
    }

    fn make(&self) -> std::io::Result<()> {
        std::fs::create_dir(self.beside())
    }

    /// Takes away what an update that never ended left.
    fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(self.beside()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Checks `image` and the app in it, which must be `version`, and lays
    /// that beside the app. The app itself isn't touched.
    pub fn lay(&self, image: &Path, version: Version) -> Result<Laid> {
        self.lay_if(image, version, is_ours)
    }

    fn lay_if(
        &self,
        image: &Path,
        version: Version,
        is_ours: impl Fn(&Path, &str) -> bool,
    ) -> Result<Laid> {
        if !is_ours(image, OURS) {
            return Err(Error::NotOurs);
        }
        self.clear()
            .and_then(|()| self.make())
            .map_err(Error::Unplaced)?;
        // From here on, dropping it takes it away again.
        let laid = Laid {
            app: self.app.clone(), // each says where it goes
            beside: self.beside(),
        };
        let open = laid.beside.join("image");
        std::fs::create_dir(&open).map_err(Error::Unplaced)?;
        let opened = Opened::new(image, &open)?;
        let copied = run(
            "/usr/bin/ditto",
            &[
                open.join("Sequelizer.app").as_os_str(),
                laid.app_in_it().as_os_str(),
            ],
        );
        drop(opened);
        copied?;
        // The copy is what will run, so it is what is checked.
        if !is_ours(&laid.app_in_it(), &format!("{NAMED} and {OURS}")) {
            return Err(Error::NotOurs);
        }
        let holds = version_of(&laid.app_in_it())?;
        if holds != version.to_string() {
            return Err(Error::Another(holds.into()));
        }
        Ok(laid)
    }
}

/// macOS runs what was never moved from Downloads from a random folder of
/// its own, read-only.
fn program_is_translocated(app: &Path) -> bool {
    app.components()
        .any(|part| part.as_os_str() == "AppTranslocation")
}

impl Laid {
    fn app_in_it(&self) -> PathBuf {
        self.beside.join("Sequelizer.app")
    }

    /// Where the app is.
    #[must_use]
    pub fn app(&self) -> &Path {
        &self.app
    }

    /// Puts the new one in the app's place. Where that fails, the app is
    /// put back as it was.
    pub fn swap(&self) -> Result<()> {
        let old = self.beside.join("Before.app");
        std::fs::rename(&self.app, &old).map_err(Error::Unplaced)?;
        std::fs::rename(self.app_in_it(), &self.app).map_err(|error| {
            match std::fs::rename(&old, &self.app) {
                Ok(()) => Error::Unplaced(error),
                Err(back) => Error::NoPlace(
                    format!(
                        "The new version couldn’t be put in place, nor this one put back ({back}). \
                         It is in {}",
                        old.display()
                    )
                    .into(),
                ),
            }
        })
    }
}

impl Drop for Laid {
    fn drop(&mut self) {
        // The only copy of the app there is, if it couldn't be put back.
        if self.app.exists() {
            // What stays is taken away by the next update.
            std::fs::remove_dir_all(&self.beside).ok();
        }
    }
}

/// An image while it is open.
struct Opened<'a>(&'a Path);

impl<'a> Opened<'a> {
    fn new(image: &Path, at: &'a Path) -> Result<Self> {
        let args = [
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ];
        let args: Vec<&OsStr> = args
            .iter()
            .map(OsStr::new)
            .chain([at.as_os_str(), image.as_os_str()])
            .collect();
        while_busy(&WAITS, || run("/usr/bin/hdiutil", &args))?;
        Ok(Self(at))
    }
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        let close = ["detach", "-force"].map(OsStr::new);
        // One left open is read-only, and goes when the Mac restarts.
        run(
            "/usr/bin/hdiutil",
            &[close[0], self.0.as_os_str(), close[1]],
        )
        .ok();
    }
}

/// How long to wait before each further try at opening an image: 15
/// seconds in all, and nothing where the first one works.
const WAITS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

/// Tries again after each of `waits` while macOS says it is only busy, as it
/// does where many images are opened at once. Anything else is final.
fn while_busy<T>(waits: &[Duration], mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    for wait in waits {
        match attempt() {
            Err(Error::Unopened(why)) if is_busy(&why) => std::thread::sleep(*wait),
            done => return done,
        }
    }
    attempt()
}

fn is_busy(why: &str) -> bool {
    ["Resource temporarily unavailable", "Resource busy"]
        .iter()
        .any(|busy| why.contains(busy))
}

fn run(program: &str, args: &[&OsStr]) -> Result<Box<str>> {
    let failed = |why: &str| Error::Unopened(why.trim().into());
    let done = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| failed(&error.to_string()))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).trim().into());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    Err(failed(said.lines().last().unwrap_or("it didn’t say why")))
}

/// Whether `what` is whole and meets `requirement`, as macOS sees it.
fn is_ours(what: &Path, requirement: &str) -> bool {
    let requirement = format!("-R={requirement}");
    let args = [
        "--verify",
        "--deep",
        "--strict",
        "--check-notarization",
        &requirement,
    ];
    let args: Vec<&OsStr> = args
        .iter()
        .map(OsStr::new)
        .chain([what.as_os_str()])
        .collect();
    run("/usr/bin/codesign", &args).is_ok()
}

fn version_of(app: &Path) -> Result<String> {
    let plist = app.join("Contents/Info.plist");
    let args = ["-extract", "CFBundleShortVersionString", "raw"].map(OsStr::new);
    let [extract, version, raw] = args;
    run(
        "/usr/bin/plutil",
        &[extract, version, raw, plist.as_os_str()],
    )
    .map(String::from)
}

// Made of macOS's own programs, so there only.
#[cfg(target_os = "macos")]
#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a Sequelizer in it that says `version`, and an image
    /// of another that says `next`.
    fn installed(name: &str, version: &str, next: &str) -> (PathBuf, Place, PathBuf) {
        let folder =
            std::env::temp_dir().join(format!("sequelizer-place-{name}-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("source")).unwrap();
        app(&folder.join("Sequelizer.app"), version);
        app(&folder.join("source/Sequelizer.app"), next);
        let image = folder.join("new.dmg");
        let args = ["create", "-quiet", "-srcfolder"].map(OsStr::new);
        let [create, quiet, from] = args;
        run(
            "/usr/bin/hdiutil",
            &[
                create,
                quiet,
                from,
                folder.join("source").as_os_str(),
                image.as_os_str(),
            ],
        )
        .unwrap();
        let place = Place::of(&folder.join("Sequelizer.app/Contents/MacOS/sequelizer")).unwrap();
        (folder, place, image)
    }

    fn app(at: &Path, version: &str) {
        std::fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
        let plist = format!(
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
             <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
        );
        std::fs::write(at.join("Contents/Info.plist"), plist).unwrap();
        std::fs::write(at.join("Contents/MacOS/sequelizer"), version).unwrap();
    }

    fn runs(folder: &Path) -> String {
        std::fs::read_to_string(folder.join("Sequelizer.app/Contents/MacOS/sequelizer")).unwrap()
    }

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn a_new_one_takes_the_place_of_the_app_and_leaves_nothing_behind() {
        let (folder, place, image) = installed("new", "0.1.1", "0.1.2");
        let laid = place.lay_if(&image, version("0.1.2"), |_, _| true).unwrap();
        assert_eq!(runs(&folder), "0.1.1", "untouched until asked");
        laid.swap().unwrap();
        assert_eq!(runs(&folder), "0.1.2");
        drop(laid);
        assert!(!folder.join(BESIDE).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// GitHub's Macs said this twice running, and an update gave up on it.
    #[test]
    fn a_busy_mac_is_asked_again_and_any_other_refusal_is_final() {
        const BUSY: &str = "hdiutil: attach failed - Resource temporarily unavailable";
        let after = |busy: u32, then: std::result::Result<(), &'static str>| {
            let mut tries = 0;
            let done = while_busy(&[Duration::ZERO; 3], || {
                tries += 1;
                let said = if tries <= busy { Err(BUSY) } else { then };
                said.map_err(|why| Error::Unopened(why.into()))
            });
            (tries, done)
        };
        assert!(matches!(after(0, Ok(())), (1, Ok(()))));
        assert!(matches!(after(2, Ok(())), (3, Ok(()))));
        let (tries, done) = after(9, Ok(()));
        assert_eq!(tries, 4, "it ends");
        assert!(matches!(done, Err(Error::Unopened(why)) if &*why == BUSY));
        let (tries, done) = after(0, Err("image not recognised"));
        assert_eq!((tries, done.is_err()), (1, true));
    }

    #[test]
    fn one_that_isnt_ours_is_refused_and_the_app_stays() {
        let (folder, place, image) = installed("theirs", "0.1.1", "0.1.2");
        // Nobody signed it.
        assert!(matches!(
            place.lay(&image, version("0.1.2")),
            Err(Error::NotOurs)
        ));
        // The image is ours, the app in it isn't.
        let only_image = |what: &Path, _: &str| what.extension() == Some(OsStr::new("dmg"));
        let laid = place.lay_if(&image, version("0.1.2"), only_image);
        assert!(matches!(laid, Err(Error::NotOurs)));
        // Ours, but an older one offered as new.
        let laid = place.lay_if(&image, version("0.2.0"), |_, _| true);
        assert!(matches!(laid, Err(Error::Another(holds)) if &*holds == "0.1.2"));
        assert_eq!(runs(&folder), "0.1.1");
        assert!(!folder.join(BESIDE).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn where_the_new_one_cant_go_the_app_is_put_back() {
        let (folder, place, image) = installed("back", "0.1.1", "0.1.2");
        let laid = place.lay_if(&image, version("0.1.2"), |_, _| true).unwrap();
        std::fs::remove_dir_all(laid.app_in_it()).unwrap();
        assert!(matches!(laid.swap(), Err(Error::Unplaced(_))));
        drop(laid);
        assert_eq!(runs(&folder), "0.1.1");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_copy_that_cant_be_changed_says_why() {
        let why = |program: &str| Place::of(Path::new(program)).unwrap_err().to_string();
        assert!(
            why("/Volumes/Sequelizer/Sequelizer.app/Contents/MacOS/sequelizer").contains("Drag")
        );
        let random =
            "/private/var/folders/x/T/AppTranslocation/Y/d/Sequelizer.app/Contents/MacOS/s";
        assert!(why(random).contains("Drag"));
        assert!(why("/usr/bin/sequelizer").contains("wasn’t installed"));
        assert!(
            why("/System/Applications/Sequelizer.app/Contents/MacOS/s").contains("can’t change")
        );
    }
}
