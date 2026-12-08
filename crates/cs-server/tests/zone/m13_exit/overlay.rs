//! Compose a test-only PKG-043 overlay using the same package core as cs-pack.

use super::*;
use cs_pack_core::{PackageManifest, package::AssetEntry};
use toml::{Table as Document, Value};

#[derive(Default)]
pub(super) struct Overlay {
    docs: BTreeMap<String, (PackRole, Document)>,
    assets: BTreeMap<String, (AssetKind, PackRole, Vec<u8>)>,
}

impl Overlay {
    pub(super) fn values(
        &mut self,
        content: &ContentBundle,
        group: &str,
        role: PackRole,
        values: &[(&str, Value)],
    ) {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let mut files = Vec::new();
        for (key, value) in values {
            let (group_key, name) = key.rsplit_once('.').unwrap();
            // A key not yet set goes to its own file: a server-marked key to its profile/world/ file (PKG-034).
            let default = schema.entry(key).map(cs_profile::Entry::file);
            let origin = match content.profile.origin(key) {
                Some(cs_profile::Origin::File(file)) => file.clone(),
                Some(cs_profile::Origin::Default) => default.unwrap(),
                None => panic!("unknown overlay key {key}"),
            };
            let role = if cs_server_data::profiles::is_world_file(&origin) {
                PackRole::Server
            } else {
                role
            };
            let doc = self.doc(content, &origin, role);
            // profile/characters.toml uses the group implicitly. The front
            // document and the shared merchant files use explicit sections.
            let mut section = doc;
            if origin != "profile/characters.toml" {
                for part in group_key.split('.') {
                    section = section
                        .entry(part)
                        .or_insert_with(|| Value::Table(Document::new()))
                        .as_table_mut()
                        .unwrap();
                }
            }
            section.insert(name.into(), value.clone());
            files.push(origin);
        }
        if files.iter().any(|file| self.docs.contains_key(file)) {
            let manifest = self.doc(content, "profile/profile.toml", PackRole::Both);
            let parts = manifest
                .entry("parts")
                .or_insert_with(|| Value::Table(Document::new()))
                .as_table_mut()
                .unwrap();
            let values = parts
                .entry("values")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .unwrap();
            if !values.iter().any(|value| value.as_str() == Some(group)) {
                values.push(Value::String(group.into()));
            }
        }
    }

    fn doc(&mut self, content: &ContentBundle, id: &str, role: PackRole) -> &mut Document {
        &mut self
            .docs
            .entry(id.into())
            .or_insert_with(|| {
                let id = id.parse().unwrap();
                content.resolver.get(&id).map_or_else(
                    || (role, Document::new()),
                    |asset| {
                        let bytes = content.resolver.read(&id).unwrap();
                        (asset.entry().role, toml::from_slice(&bytes).unwrap())
                    },
                )
            })
            .1
    }

    pub(super) fn table(&mut self, content: &ContentBundle, name: &str, source: &str) {
        let id = cs_profile::compiled_table_id(name);
        let table = compile_format(
            content.profile.tables().schema(name).unwrap(),
            &id,
            source.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        self.assets
            .insert(id, (AssetKind::Table, PackRole::Server, table.bytes));
    }

    pub(super) fn compose(self, source: &Path, content: &ContentBundle) -> BuiltRelease {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_owned();
        let limits = Limits::default();
        let source = BlobStore::new(source.canonicalize().unwrap(), limits);
        let store = BlobStore::new(&root, limits);
        let mut packages = content.release.packages().to_vec();
        let mut builder =
            PackageBuilder::new(&store, "test.m13-exit".parse().unwrap(), Version::new(1, 0, 0));
        for pin in &packages {
            builder.add_overlay(pin.name.clone());
        }
        let mut assets = self.assets;
        assets.extend(self.docs.into_iter().map(|(id, (role, doc))| {
            (
                id,
                (
                    AssetKind::Profile,
                    role,
                    toml::to_string(&doc).unwrap().into_bytes(),
                ),
            )
        }));
        for (id, (kind, role, bytes)) in &assets {
            add(&mut builder, id, *kind, *role, bytes);
        }
        let (manifest, _) = builder.build().unwrap();
        let mut overlay: BTreeMap<_, _> = manifest
            .assets()
            .iter()
            .map(|entry| (entry.id.clone(), entry.clone()))
            .collect();
        let mut profile_api = None;
        for pin in &mut packages {
            let package = PackageManifest::read(&source, pin.manifest_hash).unwrap();
            if package.carries_profile() {
                // PKG-044 admits one profile package. In the temporary stack,
                // relocate the resolved profile entries into the last package
                // and leave all original blobs and manifests read-only.
                profile_api = package.profile_api();
                for entry in package.assets().iter().filter(|entry| is_profile(entry)) {
                    if content.resolver.get(&entry.id).is_some() {
                        overlay.entry(entry.id.clone()).or_insert_with(|| entry.clone());
                    }
                }
                pin.manifest_hash = write_manifest(
                    &store,
                    &package,
                    None,
                    package.assets().iter().filter(|entry| !is_profile(entry)),
                );
            } else {
                stage_blob(&source, &store, pin.manifest_hash);
            }
            for entry in package.assets() {
                stage_blob(&source, &store, entry.hash);
            }
        }
        packages.push(ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash: write_manifest(&store, &manifest, profile_api, overlay.values()),
        });
        let identity = content.release.identity();
        let file = root
            .join("channels")
            .join(format!("{}.release", identity.channel));
        let release = ReleaseManifest::new(
            identity,
            OffsetDateTime::UNIX_EPOCH,
            packages,
            content.release.client().clone(),
        )
        .unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, release.encode_zstd(&limits).unwrap()).unwrap();
        BuiltRelease {
            _dir: dir,
            root,
            realm_file: None,
        }
    }
}

fn add<'a>(builder: &mut PackageBuilder<'a>, id: &str, kind: AssetKind, role: PackRole, bytes: &'a [u8]) {
    builder
        .add_asset(PackageAsset {
            id: id.parse().unwrap(),
            kind,
            format: admitted::current(kind.as_str()).unwrap(),
            role,
            bytes,
            already_compressed: false,
        })
        .unwrap();
}

fn is_profile(entry: &AssetEntry) -> bool {
    entry.id.as_str().starts_with("profile/")
}

fn write_manifest<'a>(
    store: &BlobStore,
    template: &PackageManifest,
    api: Option<u32>,
    assets: impl Iterator<Item = &'a AssetEntry>,
) -> cs_pack_core::BlobHash {
    let limits = store.limits();
    let mut doc: serde_json::Value = serde_json::from_slice(&template.encode_json(limits).unwrap()).unwrap();
    doc["assets"] = serde_json::to_value(assets.collect::<Vec<_>>()).unwrap();
    if let Some(api) = api {
        doc["profile_api"] = api.into();
    } else {
        doc.as_object_mut().unwrap().remove("profile_api");
    }
    let manifest = PackageManifest::decode_json(&serde_json::to_vec(&doc).unwrap(), limits).unwrap();
    store
        .write(&manifest.encode_json(limits).unwrap(), false)
        .unwrap()
        .hash
}

fn stage_blob(source: &BlobStore, target: &BlobStore, hash: cs_pack_core::BlobHash) {
    let src = source.blob_path(hash);
    let dst = target.blob_path(hash);
    // Existing replacement blobs and omitted client blobs need no staging.
    if dst.exists() || !src.is_file() {
        return;
    }
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(src, dst).unwrap();
    #[cfg(not(unix))]
    fs::copy(src, dst).unwrap();
}
