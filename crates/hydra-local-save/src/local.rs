use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::artifact::{Artifact, GameId};
use crate::error::Result;
use crate::storage::{Storage, Tar};

/// Backups in a folder, by default `Backups` in the data folder of the launcher.
#[derive(Debug, Clone)]
pub struct LocalFolder {
    pub root: PathBuf,
}

impl LocalFolder {
    fn dir(&self, game: &GameId) -> Result<PathBuf> {
        Ok(self.root.join(game.folder()?))
    }

    fn files(&self, artifact: &Artifact) -> Result<(PathBuf, PathBuf)> {
        artifact.check()?;
        let dir = self.dir(&artifact.game())?;
        Ok((
            dir.join(artifact.file("json")),
            dir.join(artifact.file("tar")),
        ))
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl Storage for LocalFolder {
    fn list(&self, game: &GameId) -> Result<Vec<Artifact>> {
        let dir = self.dir(game)?;
        let entries = match fs::read_dir(&dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            result => result?,
        };
        let mut artifacts = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let Some(name) = name.to_str().filter(|name| name.ends_with(".json")) else {
                continue;
            };
            match Artifact::parse(&fs::read(dir.join(name))?, game, name) {
                Ok(artifact) => artifacts.push(artifact),
                Err(error) => log::error!("backup metadata {name}: {error}"),
            }
        }
        Ok(artifacts)
    }

    fn upload(&self, tar: &Path, artifact: &Artifact) -> Result<()> {
        let (metadata, stored) = self.files(artifact)?;
        let dir = self.dir(&artifact.game())?;
        fs::create_dir_all(&dir)?;
        let result = fs::copy(tar, &stored)
            .map_err(Into::into)
            .and_then(|_| artifact.write(&dir));
        if result.is_err() {
            let _ = remove(&metadata);
            let _ = remove(&stored);
        }
        result
    }

    fn download(&self, artifact: &Artifact) -> Result<Tar> {
        let (_, path) = self.files(artifact)?;
        fs::metadata(&path)?;
        Ok(Tar { path, _copy: None })
    }

    fn delete(&self, artifact: &Artifact) -> Result<()> {
        let (metadata, tar) = self.files(artifact)?;
        remove(&metadata)?;
        Ok(remove(&tar)?)
    }

    fn update(&self, artifact: &Artifact, change: &dyn Fn(&mut Artifact)) -> Result<()> {
        let (metadata, _) = self.files(artifact)?;
        let game = artifact.game();
        let name = artifact.file("json");
        let mut stored = Artifact::parse(&fs::read(metadata)?, &game, &name)?;
        change(&mut stored);
        stored.write(&self.dir(&game)?)
    }

    fn test(&self) -> Result<String> {
        fs::create_dir_all(&self.root)?;
        let probe = self
            .root
            .join(format!(".write-test-{}", Artifact::new_id()));
        fs::write(&probe, "ok")?;
        fs::remove_file(&probe)?;
        Ok(self.root.display().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    pub fn sample(object_id: &str) -> Artifact {
        Artifact {
            id: Artifact::new_id(),
            shop: "steam".into(),
            object_id: object_id.into(),
            created_at: Artifact::now(),
            ..Artifact::default()
        }
    }

    #[test]
    fn stores_lists_changes_and_deletes() {
        let dir = test_dir("local");
        let storage = LocalFolder {
            root: dir.join("Backups"),
        };
        let tar = dir.join("bundle.tar");
        fs::write(&tar, "tar").unwrap();
        let (one, two, foreign) = (sample("1"), sample("1"), sample("2"));
        assert_eq!(storage.list(&one.game()).unwrap(), []);
        for artifact in [&one, &two, &foreign] {
            storage.upload(&tar, artifact).unwrap();
        }
        let game_dir = dir.join("Backups/steam-1");
        assert!(game_dir.join(format!("{}.tar", one.id)).is_file());
        // a copied, a broken and an unfinished file
        let metadata = game_dir.join(format!("{}.json", one.id));
        fs::copy(
            &metadata,
            game_dir.join(format!("{}.json", Artifact::new_id())),
        )
        .unwrap();
        fs::write(game_dir.join("broken.json"), "{").unwrap();
        fs::write(game_dir.join("x.json.tmp"), "{").unwrap();
        assert_eq!(storage.list(&one.game()).unwrap().len(), 2);

        storage.rename(&one, "label").unwrap();
        storage.set_frozen(&one, true).unwrap();
        let listed = storage.list(&one.game()).unwrap();
        let changed = listed.iter().find(|item| item.id == one.id).unwrap();
        assert_eq!(changed.label.as_deref(), Some("label"));
        assert!(changed.is_frozen);

        assert_eq!(
            fs::read(storage.download(&one).unwrap().path).unwrap(),
            b"tar"
        );
        storage.delete(&one).unwrap();
        storage.delete(&one).unwrap();
        assert!(storage.download(&one).is_err());
        assert_eq!(storage.list(&one.game()).unwrap().len(), 1);
        assert!(storage.download(&two).is_ok() && storage.download(&foreign).is_ok());
        assert!(storage.test().is_ok());
        assert_eq!(fs::read_dir(dir.join("Backups")).unwrap().count(), 2);
    }

    #[test]
    fn identifiers_never_leave_the_folder() {
        let dir = test_dir("local-ids");
        let storage = LocalFolder {
            root: dir.join("b"),
        };
        let mut artifact = sample("1");
        artifact.id = "../../secret".into();
        assert!(storage.delete(&artifact).is_err() && storage.download(&artifact).is_err());
        artifact = sample("../..");
        assert!(storage.delete(&artifact).is_err());
        assert!(storage.list(&artifact.game()).is_err());
    }
}
