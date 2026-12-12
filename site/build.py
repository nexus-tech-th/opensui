"""Run python3 site/build.py, then serve site/dist on localhost and open /opensui/.

Only dist/opensui is uploaded to Pages. Reuse the app icon and README social
preview directly from the checkout. The H.264 walkthrough is the original from
scripts/demo/record-live-demo.mjs and workspace.webp is its opening frame.
Host Grotesk Latin is the variable font from @fontsource-variable/host-grotesk
5.3.1, distributed under the accompanying SIL Open Font License. The provider
list uses the MIT-licensed marquee-row module from Taste Skill 2.5.1.
"""

from pathlib import Path
import shutil


SITE = Path(__file__).resolve().parent
OUTPUT = SITE / "dist" / "opensui"
PUBLIC = (
    SITE / "index.html",
    SITE / "site.css",
    SITE / "site.js",
    SITE / "assets/demo.mp4",
    SITE / "assets/workspace.webp",
    SITE / "assets/host-grotesk-latin.woff2",
    SITE / "assets/host-grotesk-OFL.txt",
    SITE / "assets/moments/marquee-row/moment.js",
    SITE / "assets/moments/marquee-row/moment.css",
    SITE / "assets/moments/LICENSE.txt",
    SITE.parent / "apps/web-ui/public/icon.svg",
    SITE.parent / "docs/assets/readme/social-preview.png",
)


def build():
    for source in PUBLIC:
        if source.resolve() != source or not source.is_file():
            raise ValueError(f"Expected a regular file at {source}")

    # Start empty on reruns too. Never follow links out of the build directory.
    if OUTPUT.resolve() != OUTPUT:
        raise ValueError(f"Refusing to build through a symlink at {OUTPUT}")
    if OUTPUT.exists():
        shutil.rmtree(OUTPUT)
    for source in PUBLIC:
        if source.is_relative_to(SITE):
            dest = OUTPUT / source.relative_to(SITE)
        else:
            dest = OUTPUT / "assets" / source.name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, dest)
    print(f"Built {len(PUBLIC)} public files in {OUTPUT}")


if __name__ == "__main__":
    build()
