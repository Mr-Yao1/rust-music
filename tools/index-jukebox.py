#!/usr/bin/env python3
"""Build the offline National Jukebox index from LOC metadata and its audio manifest.

Usage: python tools/index-jukebox.py metadata.jsonl manifest.json
Only catalogue metadata is read. No network requests or audio files are needed.
"""

import argparse
import json
from pathlib import Path
import re


OUTPUT = Path(__file__).resolve().parents[1] / "src" / "jukebox.tsv"
ITEM = re.compile(r"https?://www\.loc\.gov/item/jukebox-([1-9][0-9]*)/")
DATE = re.compile(r"([0-9]{4})(?:-[0-9]{2}-[0-9]{2})?")


def clean(value):
    if not isinstance(value, str):
        return ""
    return " ".join(re.sub(r"[\x00-\x1f\x7f]", " ", value).split())


def manifest_index(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    files = {}
    for row in data["rows"]:
        entry = dict(zip(data["cols"], row, strict=True))
        item = entry["item_id"]
        match = ITEM.fullmatch(item) if isinstance(item, str) else None
        if not match:
            continue
        identifier = match[1]
        filename = f"jukebox-{identifier}_1.mp3"
        size = entry["size"]
        if (
            entry["filename"] != filename
            or entry["object_key"] != f"data.labs.loc.gov/jukebox/audio/{filename}"
            or type(size) is not int
            or size <= 0
        ):
            continue
        if item in files:
            raise ValueError(f"Duplicate manifest item {item}")
        files[item] = (int(identifier), size)
    return files


def display_name(name, role):
    if role.endswith(" Group"):
        return name
    # Bracketed aliases can contain commas that do not separate name parts.
    person, bracket, alias = name.partition(" [")
    parts = person.split(", ")
    if len(parts) < 2:
        return name
    surname, given, *suffix = parts
    full = f"{given} {surname}"
    if suffix:
        full = f"{full}, Jr." if suffix == ["Jr."] else " ".join([*suffix, full])
    return full + bracket + alias


def artist(record):
    kind = record.get("Audio_type")
    if kind == "Vocal":
        roles = ("Vocal Group", "Vocalist")
    elif kind in ("Instrumental", "Instrumental with vocal refrain"):
        roles = ("Musical Group", "Instrumentalist")
    else:
        return ""
    people = {}
    for credit in record.get("Contributors") or []:
        role = clean(credit.get("Role")).partition(" -- ")[0]
        name = clean(credit.get("Name"))
        if name:
            people.setdefault(role, []).append(name)
    for role in (*roles, "Performer", "Leader", "Conductor"):
        if role in people:
            names = (display_name(name, role) for name in people[role])
            return " / ".join(dict.fromkeys(names))
    return ""


def build(metadata, manifest):
    files = manifest_index(manifest)
    songs = {}
    with metadata.open(encoding="utf-8") as source:
        for line in source:
            if not line.strip():
                continue
            record = json.loads(line)
            match = files.get(record.get("Id"))
            date = DATE.fullmatch(clean(record.get("Date")))
            if not match or not date or not 1 <= int(date[1]) <= 1922:
                continue
            title = clean(record.get("Title"))
            performer = artist(record)
            if not title or not performer:
                continue
            identifier, size = match
            if identifier in songs:
                raise ValueError(f"Duplicate metadata ID {identifier}")
            songs[identifier] = (date[1], title, performer, size)
    return sorted(songs.items())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metadata", type=Path)
    parser.add_argument("manifest", type=Path)
    args = parser.parse_args()
    rows = build(args.metadata, args.manifest)
    if not rows:
        parser.error("No matching records, existing index unchanged")
    with OUTPUT.open("w", encoding="utf-8", newline="\n") as out:
        for identifier, (year, title, performer, size) in rows:
            out.write(f"{identifier}\t{year}\t{title}\t{performer}\t{size}\n")
    print(f"{len(rows)} recordings written to {OUTPUT}")


if __name__ == "__main__":
    main()
