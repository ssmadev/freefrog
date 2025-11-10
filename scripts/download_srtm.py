#!/usr/bin/env python3
import argparse
import os
import sys
import zipfile
from urllib.parse import urljoin

import requests

SRTM_URL_TEMPLATE = (
    "https://e4ftl01.cr.usgs.gov/MEASURES/SRTMGL1.003/2000.02.11/{tile}.SRTMGL1.hgt.zip"
)


def ensure_earthdata_session(session: requests.Session, start_url: str, username: str, password: str) -> None:
    """Perform the minimal OAuth handshake NASA expects.

    The flow is:
      1. Request the resource (302 to Earthdata oauth/authorize)
      2. GET the authorize URL with HTTP Basic auth to exchange credentials for a code
      3. Follow the redirect back to e4ftl01, which sets a DATA cookie
    After this, the original URL can be fetched with the established cookie.
    """

    resp = session.get(start_url, allow_redirects=False)
    if resp.status_code != 302 or "Location" not in resp.headers:
        raise RuntimeError(
            f"Unexpected response while starting login flow: {resp.status_code}"
        )

    authorize_url = urljoin(resp.url, resp.headers["Location"])
    resp = session.get(
        authorize_url,
        auth=(username, password),
        allow_redirects=False,
    )
    if resp.status_code not in (301, 302) or "Location" not in resp.headers:
        raise RuntimeError(
            f"Earthdata authorization failed (status {resp.status_code})."
        )

    callback_url = urljoin(resp.url, resp.headers["Location"])
    resp = session.get(callback_url, allow_redirects=False)
    if resp.status_code not in (301, 302) or "Location" not in resp.headers:
        raise RuntimeError(
            f"Earthdata callback did not redirect as expected (status {resp.status_code})."
        )

    # Final redirect points back to the original asset. One more GET will
    # be issued by the caller for the actual download, now that the cookie
    # jar contains the DATA session cookie.


def download_tile(tile: str, username: str, password: str, output_dir: str) -> str:
    url = SRTM_URL_TEMPLATE.format(tile=tile)
    os.makedirs(output_dir, exist_ok=True)
    zip_path = os.path.join(output_dir, f"{tile}.zip")

    session = requests.Session()
    ensure_earthdata_session(session, url, username, password)

    with session.get(url, stream=True) as resp:
        if resp.status_code != 200:
            raise RuntimeError(
                f"Failed to download {tile}: HTTP {resp.status_code}\n{resp.text}"  # type: ignore[arg-type]
            )
        total = int(resp.headers.get("Content-Length", 0))
        downloaded = 0
        chunk_size = 1024 * 64
        with open(zip_path, "wb") as handle:
            for chunk in resp.iter_content(chunk_size):
                if chunk:
                    handle.write(chunk)
                    downloaded += len(chunk)
                    if total:
                        done = int(50 * downloaded / total)
                        percent = downloaded / total * 100
                        sys.stdout.write(
                            "\r[{}{}] {:5.1f}%".format(
                                "#" * done, "." * (50 - done), percent
                            )
                        )
                        sys.stdout.flush()
    if total:
        sys.stdout.write("\n")

    return zip_path


def unzip_hgt(zip_path: str) -> str:
    with zipfile.ZipFile(zip_path) as archive:
        for name in archive.namelist():
            if name.lower().endswith(".hgt"):
                hgt_path = os.path.join(os.path.dirname(zip_path), name)
                archive.extract(name, os.path.dirname(zip_path))
                return hgt_path
    raise RuntimeError("No .hgt file found inside archive")


def main():
    parser = argparse.ArgumentParser(description="Download an SRTM tile from NASA Earthdata")
    parser.add_argument("tile", help="Tile name, e.g. N36E029")
    parser.add_argument("username", help="Earthdata username (email)")
    parser.add_argument("password", help="Earthdata password")
    parser.add_argument("--out", default="downloads", help="Output directory")
    parser.add_argument("--keep-zip", action="store_true", help="Keep the downloaded ZIP file")
    args = parser.parse_args()

    print(f"Downloading {args.tile} from NASA…")
    zip_path = download_tile(args.tile, args.username, args.password, args.out)
    hgt_path = unzip_hgt(zip_path)
    print(f"Saved height data to {hgt_path}")

    if not args.keep_zip:
        os.remove(zip_path)
        print("ZIP archive removed (use --keep-zip to retain it).")

if __name__ == "__main__":
    main()
