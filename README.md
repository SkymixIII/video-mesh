# videomesh

Transforme des **photos** (JPEG, PNG, TIFF, WebP, HEIC, RAW : CR2, CR3, NEF, ARW, DNG, RAF, ORF, RW2…) et/ou des **vidéos** (MP4, MOV, MXF, MKV, AVI, MTS…) en **mesh 3D texturé** (OBJ + MTL + textures, ou glTF/GLB, ou PLY).

Le mesh n'est volontairement pas optimisé (pas de retopologie ni de lissage) : l'objectif est d'obtenir rapidement un mesh dense avec ses textures, à remesher ensuite dans votre logiciel habituel.

## Comment ça marche

| Étape | Outil | Rôle |
|---|---|---|
| 1. Ingestion | Pillow, rawpy, ffmpeg | Décodage RAW, rotation EXIF, extraction des images des vidéos (en gardant la plus nette de chaque groupe), regroupement par caméra |
| 2. Structure from Motion | COLMAP | Points clés, appariement, positions et optique des caméras |
| 3. Nuage dense | OpenMVS `DensifyPointCloud` | Cartes de profondeur fusionnées |
| 4. Mesh | OpenMVS `ReconstructMesh` | Surface triangulée |
| 5. Texture | OpenMVS `TextureMesh` | Atlas de textures + export OBJ/GLB/PLY |

Chaque étape est mémorisée : en cas d'interruption, relancez la même commande avec `--resume`.

## Utilisation

```bash
# Un dossier de photos (JPEG/RAW mélangés possible)
videomesh ~/Photos/statue -o statue_3d

# Une ou plusieurs vidéos, export glTF binaire
videomesh tour_objet.mp4 plan2.mov -o objet_3d --format glb

# Photos + vidéo ensemble, qualité maximale
videomesh photos/ rush.mxf -o scene --quality high
```

Le résultat est dans le dossier de sortie : `textured.obj`, `textured.mtl` et les images de texture `textured_material_*_map_Kd.*`. Le dossier `work/` contient les étapes intermédiaires (supprimez-le ou utilisez `--clean`).

Options utiles :

| Option | Effet |
|---|---|
| `--format obj\|glb\|gltf\|ply` | Format de sortie (défaut `obj`) |
| `--quality draft\|normal\|high` | Résolution du nuage dense : `draft` rapide pour tester, `high` pleine résolution |
| `--max-frames N` | Nombre total d'images tirées des vidéos (défaut 300) |
| `--fps N` | Force la cadence d'extraction des vidéos |
| `--max-size N` | Grand côté max des images en pixels (défaut 3200, `0` = taille d'origine) |
| `--matcher sequential` | Appariement séquentiel, bien plus rapide pour une longue vidéo |
| `--gpu on\|off` | GPU pour COLMAP (activé automatiquement si COLMAP est compilé avec CUDA) |
| `--decimate 0.5` | Réduit le nombre de triangles (par défaut aucune réduction) |
| `--texture-size N` | Taille max de chaque texture (défaut 8192) |
| `--resume` | Reprend après la dernière étape terminée |
| `--check` | Vérifie que COLMAP, OpenMVS et ffmpeg sont trouvés |

## Installation

Il faut Python 3.9+, plus trois outils externes : **ffmpeg**, **COLMAP** et **OpenMVS**.

```bash
pip install .            # ajoute la commande « videomesh »
pip install .[heif]      # optionnel : photos HEIC d'iPhone
videomesh --check
```

### Windows

1. ffmpeg : `winget install Gyan.FFmpeg`
2. COLMAP : télécharger la version **CUDA** sur <https://github.com/colmap/colmap/releases> (beaucoup plus rapide avec une carte NVIDIA) et dézipper.
3. OpenMVS : télécharger les binaires Windows sur <https://github.com/cdcseacave/openMVS/releases> et dézipper.
4. Indiquer les chemins, soit en options, soit en variables d'environnement :

```powershell
setx VIDEOMESH_COLMAP "C:\outils\COLMAP\COLMAP.bat"
setx VIDEOMESH_OPENMVS_DIR "C:\outils\OpenMVS"
```

### Linux

```bash
sudo apt install ffmpeg colmap
```

OpenMVS n'est pas packagé : compilez-le (voir les étapes du `Dockerfile`) ou utilisez Docker.

### Docker (tout inclus, CPU)

```bash
docker build -t videomesh .
docker run --rm -v "$PWD:/data" videomesh /data/mes_photos -o /data/resultat
```

## Conseils de prise de vue

- Tournez autour du sujet avec **60 à 80 % de recouvrement** entre deux vues ; faites plusieurs hauteurs.
- Évitez le flou de bougé, les surfaces brillantes, transparentes ou uniformes (sans texture).
- En vidéo : déplacements lents, obturation rapide, pas de zoom pendant la prise.
- Gardez la même focale pour une série de photos (le regroupement par caméra en tire parti).

## Limites connues

- Les fichiers RAW n'apportent pas leurs métadonnées EXIF à COLMAP : la focale est alors estimée, ce qui marche bien avec assez d'images.
- Sans GPU, compter de quelques minutes (dizaine de photos, `draft`) à plusieurs heures (centaines d'images, `high`).
- Si une partie des images ne se raccroche pas à la scène, seul le plus grand modèle reconstruit est gardé.
