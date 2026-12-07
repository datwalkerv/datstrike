#!/usr/bin/env python3
"""Generate data/buymenu.json (the CS 1.6 buy menu's names and stat tables) from the game's
strings file. Run once: python3 scripts/buymenu.py <cstrike/resource/cstrike_english.txt>"""
import json, re, sys
from pathlib import Path

raw = Path(sys.argv[1]).read_bytes()
text = raw.decode("utf-16") if raw[:2] in (b"\xff\xfe", b"\xfe\xff") else raw.decode("utf-8")
# "Key"  "value" (values may span lines; \" escapes a quote)
strings = {k.lower(): v for k, v in re.findall(r'"([A-Za-z0-9_]+)"\s+"((?:[^"\\]|\\.)*)"', text)}
S = lambda key: strings[key.lower()].replace('\\"', '"')

def label(key):
    """Menu label without its "&N " hotkey, in the title case 1.6 draws it in."""
    words = re.sub(r"^&\d\s*", "", S(key)).split()
    keep = lambda w: any(c.isdigit() for c in w) or "&" in w or w.startswith(".") or w in ACRONYMS
    cap = lambda w: re.sub(r"(^|[-+(])([a-z])", lambda m: m[1] + m[2].upper(), w.lower())
    out = " ".join(w if keep(w) else cap(w) for w in words)
    return out.replace("9X19MM", "9x19mm")

ACRONYMS = {"IDF", "ES", "SMG", "HE"}
def words(v):
    """Stats in the case 1.6 draws them: each word capitalised ("Feet/Second", "(Empty)"), units after digits kept small ("1kg", "9mm")."""
    return re.sub(r"(^|[\s/(-])([a-z])", lambda m: m[1] + m[2].upper(), v.lower()).replace("N/a", "N/A")

def sentence(v):
    v = v.lower()
    return v[:1].upper() + v[1:]

STAT_ROWS = ["Price", "Origin", "Calibre", "ClipCapacity", "RateOfFire", "Weight", "ProjectileWeight", "MuzzleVelocity", "MuzzleEnergy"]

def stats(prefix):
    rows = []
    for row in STAT_ROWS:
        key = next((f"CStrike_{prefix}{row}{suf}" for suf in ("", "Loaded", "Empty") if f"cstrike_{prefix}{row}{suf}".lower() in strings), None)
        name = row + (key[len(f"CStrike_{prefix}{row}"):] if key else "")
        rows.append([words(S(f"CStrike_{name}Label")), words(S(key).lstrip(": ")) if key else ""])
    return rows

def equipment(prefix):
    desc = re.sub(r"\s*\\n\s*", " ", S(f"Cstrike_{prefix}Description")).lstrip(": ")
    return [[words(S("CStrike_PriceLabel")), S(f"Cstrike_{prefix}Price").lstrip(": ")], [words(S("Cstrike_DescriptionLabel")), sentence(desc).replace("kevlar", "Kevlar")]]

# id (weapons.json or equipment code), menu label key, stats prefix, picture (gfx/vgui), equipment?
ITEMS = [
    ("glock18", "Cstrike_Glock18", "Glock", "glock18", False),
    ("usp", "Cstrike_USP45", "USP45", "usp45", False),
    ("p228", "Cstrike_P228", "P228", "p228", False),
    ("deagle", "Cstrike_DesertEagle", "DesertEagle", "deserteagle", False),
    ("fiveseven", "Cstrike_FiveSeven", "FiveSeven", "fiveseven", False),
    ("elite", "Cstrike_Elites", "Elites", "elites", False),
    ("m3", "Cstrike_m3", "M3", "m3", False),
    ("xm1014", "Cstrike_xm1014", "XM1014", "xm1014", False),
    ("mac10", "Cstrike_MAC10", "Mac10", "mac10", False),
    ("tmp", "Cstrike_Tmp", "TMP", "tmp", False),
    ("mp5navy", "Cstrike_MP5", "MP5", "mp5", False),
    ("ump45", "Cstrike_UMP45", "UMP45", "ump45", False),
    ("p90", "Cstrike_P90", "P90", "p90", False),
    ("galil", "Cstrike_Galil", "Galil", "galil", False),
    ("famas", "Cstrike_Famas", "Famas", "famas", False),
    ("ak47", "Cstrike_AK47", "AK47", "ak47", False),
    ("scout", "Cstrike_Scout_CT", "Scout", "scout", False),
    ("m4a1", "Cstrike_M4A1", "M4A1", "m4a1", False),
    ("sg552", "Cstrike_SG552", "SG552", "sg552", False),
    ("aug", "Cstrike_Aug", "Aug", "aug", False),
    ("sg550", "Cstrike_SG550", "SG550", "sg550", False),
    ("awp", "Cstrike_AWP_CT", "AWP", "awp", False),
    ("g3sg1", "Cstrike_G3SG1", "G3SG1", "g3sg1", False),
    ("m249", "Cstrike_M249", "M249", "m249", False),
    ("vest", "Cstrike_Kevlar", "Kevlar", "kevlar", True),
    ("vesthelm", "Cstrike_Kevlar_Helmet", "KevlarHelmet", "kevlar_helmet", True),
    ("flashbang", "Cstrike_Flashbang", "Flashbang", "flashbang", True),
    ("hegrenade", "Cstrike_HE_Grenade", "HEGrenade", "hegrenade", True),
    ("smokegrenade", "Cstrike_Smoke_Grenade", "SmokeGrenade", "smokegrenade", True),
    ("defuser", "Cstrike_Defuser", "Defuser", "defuser", True),
    ("nvg", "Cstrike_NightVision_Button_CT", "Nightvision", "nightvision", True),
    ("shield", "Cstrike_Shield", "Shield", "shield", True),
]

# Top-level menu, in 1.6 order; `items` are listed in 1.6 order, and each team sees the ones it may buy.
MENUS = [
    ("pistol", "Cstrike_Pistols", "Cstrike_PistolsLabel", ["glock18", "usp", "p228", "deagle", "fiveseven", "elite"]),
    ("shotgun", "Cstrike_Shotguns", "Cstrike_ShotgunsLabel", ["m3", "xm1014"]),
    ("smg", "Cstrike_SubMachineGuns", "Cstrike_SubmachinegunsLabel", ["mac10", "tmp", "mp5navy", "ump45", "p90"]),
    ("rifle", "Cstrike_Rifles", "Cstrike_RiflesLabel", ["galil", "famas", "ak47", "scout", "m4a1", "sg552", "aug", "sg550", "awp", "g3sg1"]),
    ("mg", "Cstrike_MachineGuns", "Cstrike_MachinegunsLabel", ["m249"]),
    ("primammo", "Cstrike_Prim_Ammo", "Cstrike_PrimaryammoLabel", []),
    ("secammo", "Cstrike_Sec_Ammo", "Cstrike_SecammoLabel", []),
    ("equipment", "Cstrike_Equipment", "Cstrike_EquipmentLabel", ["vest", "vesthelm", "flashbang", "hegrenade", "smokegrenade", "defuser", "nvg", "shield"]),
]

out = {
    "source": "Generated by scripts/buymenu.py from cstrike/resource/cstrike_english.txt (Counter-Strike 1.6).",
    "title": label("Cstrike_Buy_Menu"),
    "menus": [{"id": m, "label": label(lk), "title": label(tk), "items": items} for m, lk, tk, items in MENUS],
    "items": {i: {"label": label(lk), "picture": pic, "stats": equipment(p) if eq else stats(p)} for i, lk, p, pic, eq in ITEMS},
}
Path(__file__).resolve().parent.parent.joinpath("data/buymenu.json").write_text(json.dumps(out, indent=1) + "\n")
