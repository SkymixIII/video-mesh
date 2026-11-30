# video-mesh

Programme écrit en Rust qui transforme des **photos** ou des **vidéos** en **mesh 3D texturé**.

- Photos : JPEG, PNG, TIFF, WebP, BMP et **RAW** (CR2, CR3, NEF, ARW, DNG, RAF, ORF, RW2, PEF…)
- Vidéos : MP4, MOV, **MXF**, MKV, AVI, MTS/M2TS, WebM… (tout ce que lit ffmpeg)
- Photos et vidéos peuvent être mélangées dans une même reconstruction
- Sortie : **OBJ + MTL + textures PNG**, **GLB** (textures intégrées) ou PLY
- Le mesh n'est volontairement pas optimisé (ni retopologie, ni lissage) : il est fait pour être
  remaillé ensuite, par exemple avec [remesh](https://github.com/SkymixIII/remesh)
- Deux façons de l'utiliser : une **interface graphique** (`video-mesh-gui`) ou la **ligne de commande** (`video-mesh`)

![interface](docs/interface.png)

*Château de Sceaux reconstruit à partir de 11 photos (jeu de test d'openMVG), qualité Normale.*

## Comment ça marche

video-mesh prépare les images puis pilote des outils de photogrammétrie éprouvés :

| Étape | Outil | Rôle |
|---|---|---|
| Préparation | video-mesh (+ ffmpeg) | Développe les RAW, redresse les photos (EXIF), extrait les images des vidéos en gardant la plus nette de chaque groupe de 3, regroupe les images par appareil |
| Points clés, appariement, positions des caméras | [COLMAP](https://colmap.github.io) | Retrouve la position et l'optique de chaque prise de vue |
| Nuage dense, mesh, texture | [OpenMVS](https://github.com/cdcseacave/openMVS) | Cartes de profondeur, surface, atlas de textures |
| Export | video-mesh | OBJ/MTL ou GLB, scène remise à l'endroit (Y vers le haut) |

Chaque étape terminée est mémorisée : après une interruption, coche « Reprendre » (ou `--resume`)
pour repartir de là où ça s'est arrêté.

## Installation

### 1. video-mesh

**Programme tout fait** : onglet *Actions* du dépôt GitHub, dernier build réussi, archive
`video-mesh-windows`, `video-mesh-macos` ou `video-mesh-linux` (contient `video-mesh-gui` et `video-mesh`).

**Ou compiler** avec Rust (<https://rustup.rs>) :

```sh
cargo build --release
```

Les programmes sont dans `target/release/`. Ligne de commande seule : `cargo build --release --no-default-features`.

### macOS pas à pas

```sh
# 1. Outils (Homebrew : https://brew.sh)
brew install colmap ffmpeg

# 2. OpenMVS, à compiler une fois (10 à 20 minutes)
brew install cmake eigen boost opencv cgal nanoflann nlohmann-json zstd jpeg libpng libtiff
git clone --depth 1 https://github.com/cdcseacave/VCG.git ~/src/vcglib
git clone --depth 1 --branch v2.3.0 https://github.com/cdcseacave/openMVS.git ~/src/openMVS
cmake -S ~/src/openMVS -B ~/src/openMVS/build -DCMAKE_BUILD_TYPE=Release -DVCG_ROOT=$HOME/src/vcglib \
      -DOpenMVS_USE_CUDA=OFF -DOpenMVS_USE_PYTHON=OFF -DOpenMVS_BUILD_VIEWER=OFF
cmake --build ~/src/openMVS/build -j"$(sysctl -n hw.ncpu)"
export VIDEOMESH_OPENMVS_DIR=~/src/openMVS/build/bin   # à mettre dans ~/.zshrc

# 3. video-mesh
git clone https://github.com/SkymixIII/video-mesh.git && cd video-mesh
cargo build --release                    # Rust : https://rustup.rs
./target/release/video-mesh --check      # doit dire « Tous les outils sont disponibles »
./target/release/video-mesh-gui
```

Avec le programme tout fait (archive `video-mesh-macos` des *Actions*), il faut d'abord le
rendre exécutable et lever le blocage de macOS (programme non signé) :
`chmod +x video-mesh video-mesh-gui && xattr -d com.apple.quarantine video-mesh video-mesh-gui`.

Pour un premier essai, le jeu de 11 photos du château de Sceaux suffit (environ 5 minutes) :
`git clone --depth 1 https://github.com/openMVG/ImageDataset_SceauxCastle.git`, puis ouvre le
dossier `images` dans l'interface, qualité *Brouillon*.

### 2. Les outils de photogrammétrie

| Outil | Windows | Linux | macOS |
|---|---|---|---|
| COLMAP | [archive « CUDA »](https://github.com/colmap/colmap/releases) (rapide avec une carte NVIDIA) | `sudo apt install colmap` | `brew install colmap` |
| OpenMVS | [binaires Windows](https://github.com/cdcseacave/openMVS/releases) | à compiler (voir le `Dockerfile`) | à compiler ([instructions](https://github.com/cdcseacave/openMVS/wiki/Building)) |
| ffmpeg (vidéos) | `winget install Gyan.FFmpeg` | `sudo apt install ffmpeg` | `brew install ffmpeg` |

video-mesh les cherche dans le `PATH`, à côté de son propre exécutable (ou dans un sous-dossier
`tools/`), et dans les emplacements habituels. Sinon, indique-les :

- dans l'interface : section **Outils**, bouton « Choisir… » ;
- en ligne de commande : `--colmap`, `--openmvs-dir`, `--ffmpeg` ;
- ou par variables d'environnement : `VIDEOMESH_COLMAP`, `VIDEOMESH_OPENMVS_DIR`, `VIDEOMESH_FFMPEG`.

Sous Windows, pour COLMAP, choisis `COLMAP.bat` dans le dossier dézippé.
`video-mesh --check` indique ce qui est trouvé.

## Interface graphique

1. **Photos…**, **Vidéos…** ou **Dossier…**, ou glisse des fichiers dans la fenêtre.
2. Choisis le dossier de sortie, le **format** (OBJ conseillé) et la **qualité** :
   *Brouillon* pour vérifier rapidement une prise de vue, *Normale*, ou *Haute* (pleine résolution).
3. **Reconstruire en 3D**. Les étapes s'affichent à droite, le détail dans le **Journal** (en bas à droite).
4. À la fin, le mesh texturé s'affiche dans la vue 3D (glisser pour tourner, clic droit pour déplacer,
   molette pour zoomer) et **Ouvrir le dossier du résultat** mène aux fichiers.

## Ligne de commande

```sh
# Un dossier de photos (JPEG et RAW mélangés possible)
video-mesh ~/Photos/statue -o statue_3d

# Une vidéo MXF, export GLB, test rapide
video-mesh rush.mxf -o objet_3d --format glb --quality draft

# Photos + vidéos, qualité maximale
video-mesh photos/ plan1.mov plan2.mp4 -o scene --quality high
```

| Option | Effet |
|---|---|
| `--format obj\|glb\|ply` | Format du mesh (défaut `obj`) |
| `--quality draft\|normal\|high` | Précision du nuage dense |
| `--max-frames N` | Nombre total d'images tirées des vidéos (défaut 300) |
| `--fps N` | Force la cadence d'extraction des vidéos |
| `--matcher sequential` | Appariement séquentiel : bien plus rapide pour une longue vidéo |
| `--gpu on\|off` | GPU pour COLMAP (auto : activé si COLMAP gère CUDA) |
| `--decimate 0.5` | Réduit le nombre de triangles (défaut : aucune réduction) |
| `--texture-size N` | Taille max de chaque texture (défaut 8192) |
| `--max-size N` | Réduit les photos converties à N pixels de côté (défaut : taille d'origine) |
| `--resume` | Reprend après la dernière étape terminée |
| `--clean` | Supprime le dossier de travail `SORTIE/work` à la fin |
| `-v` | Affiche toute la sortie de COLMAP et OpenMVS |

## Docker (ligne de commande, tout inclus)

```sh
docker build -t videomesh .
docker run --rm -v "$PWD:/data" videomesh /data/mes_photos -o /data/resultat
```

## Conseils de prise de vue

- Tourne autour du sujet avec **60 à 80 % de recouvrement** entre deux vues, à plusieurs hauteurs.
- Évite le flou, les surfaces brillantes, transparentes ou unies (sans motif).
- En vidéo : déplacements lents, obturation rapide, pas de zoom pendant la prise.
- Garde la même focale pour une série de photos.
- Une trentaine de photos au minimum ; plusieurs centaines pour un objet complexe.

## Temps de calcul

Sur 4 cœurs sans carte graphique, 11 photos de 6 Mpx en qualité Brouillon prennent environ 4 minutes.
Compte de quelques dizaines de minutes à plusieurs heures pour des centaines d'images en qualité
Haute. Une carte NVIDIA avec COLMAP CUDA accélère beaucoup les premières étapes.

## Limites connues

- Si une partie des images ne se raccroche pas au reste, seule la plus grande scène reconstruite est gardée
  (le journal indique combien d'images ont été positionnées).
- L'export PLY est celui d'OpenMVS tel quel (axes de COLMAP, Y vers le bas) ; OBJ et GLB sont remis à l'endroit.
