# Shrink Smithy

**Videos mit HandBrake verkleinern, ohne dessen viele Schalter.** Für macOS, Windows und Linux, auf Deutsch und Englisch.

[English](README.md) · Deutsch

![Shrink Smithy](assets/screenshot.webp)

## Was die App kann

- Fünf klare Ziele von „Ausgewogen“ bis „Kleinste Datei“. Erweitert hat die feineren Einstellungen.
- Nutzt die Grafikkarte, wo HandBrake sie unterstützt, sonst den Prozessor.
- Hält Videos unter einer Größe, etwa 10 MB für einen Chat.
- Bildausschnitt und Kürzen an echten Bildern, eine Warteschlange, die Neustarts übersteht, und ein überwachter Ordner.
- Erstellt Untertitel aus der Sprache im Video, direkt auf dem Computer.

## Download

Die Datei für das eigene System steht unter [Neueste Version](https://github.com/JustSomeInu/shrink-smithy/releases/latest). Alles Nötige ist enthalten.

| System | Datei |
| --- | --- |
| macOS (Apple-Chip) | `Shrink-Smithy_<Version>_aarch64.dmg` |
| Windows (64 Bit) | `Shrink-Smithy_<Version>_x64-setup.exe` |
| Linux (64 Bit) | `Shrink-Smithy_<Version>_amd64.AppImage` |

Der [Smithy Hub](https://github.com/JustSomeInu/smithy-hub/releases/latest) installiert und aktualisiert alle Smithy-Apps an einem Ort.

Zum Prüfen eines Downloads `SHA256SUMS.txt` von derselben Seite daneben legen und
`sha256sum -c --ignore-missing SHA256SUMS.txt` ausführen (macOS: `shasum -a 256 -c --ignore-missing SHA256SUMS.txt`).
Unter Windows das Ergebnis von `Get-FileHash <Datei>` in PowerShell mit der Liste vergleichen.

### Erster Start

Die Apps sind nicht mit einem bezahlten Zertifikat signiert, deshalb warnen macOS und Windows einmal.

- **macOS:** Die App öffnen und die Warnung schließen. Dann unter **Systemeinstellungen → Datenschutz & Sicherheit**
  bis zum Hinweis auf Shrink Smithy blättern und **Dennoch öffnen** wählen.
- **Windows:** Erscheint SmartScreen, **Weitere Informationen** und dann **Trotzdem ausführen** wählen.
- **Linux:** Die `.AppImage` ausführbar machen (Dateieigenschaften oder `chmod +x`) und starten.

### Aktualisieren

Die neue Version über die alte installieren: die neue `-setup.exe` ausführen, die App in den Programmen ersetzen oder
die `.AppImage` austauschen. Einstellungen bleiben erhalten.

## So geht es

1. Videos oder Ordner ins Fenster ziehen oder **Dateien** drücken.
2. Rechts ein Ziel wählen. Oben steht, welcher Encoder verwendet wird.
3. Mit einem Klick auf den **Zielordner** festlegen, wohin die Dateien kommen. Sonst landen sie neben dem Original.
4. **Dateien umwandeln** drücken. **Test** wandelt vorher ein kurzes Stück um. **Vergleichen** zeigt danach Original und Ergebnis im selben Moment, mit einer Linie zum Verschieben. **Ersparnis schätzen** rechnet für die ganze Liste.

Originale werden nur gelesen, nie verändert.

## Einstellungen erklärt

**Einfach** fragt nach einem Ziel und erledigt den Rest. **Erweitert** zeigt die Einstellungen von HandBrake in vier Bereichen.

### Ziele (Einfach)

| Ziel | Wofür |
| --- | --- |
| Ausgewogen (schnell) | Die normale Wahl. Gute Qualität, viel kleiner und mit Grafikkarte schnell. Verwendet H.265. |
| Archiv, hohe Qualität | Zum Aufheben. Langsam und nah am Original, mit allen Ton- und Untertitelspuren, als MKV. |
| Klein für Web / Discord | Für Chats und Webseiten. Höchstens 720p und 30 Bilder pro Sekunde. |
| 1080p Universal H.264 | Läuft auf praktisch jedem Gerät, auch auf alten. Höchstens 1080p. |
| Kleinste Datei | Mit AV1 noch kleiner, aber langsamer. Ältere Geräte spielen es eventuell nicht ab. |

**Encoder** steht normalerweise auf Automatik: die Grafikkarte, wenn sie es kann, sonst der Prozessor. Eine
Wahl von Hand lohnt sich nur, wenn die Automatik Probleme macht.

### Für jede Umwandlung

| Einstellung | Bedeutung |
| --- | --- |
| Zielordner | Hier landen die Ergebnisse. **Wie die Quelle** legt sie neben das Original. |
| Höchstens | Die größte erlaubte Dateigröße: 10, 25, 50, 100 MB oder ein eigener Wert. |
| Untertitel erstellen | Macht aus Sprache Untertitel. Die Liste daneben legt die gesprochene Sprache fest. |
| Namenszusatz | Wird an den Namen gehängt, damit das Original bleibt, etwa `clip_hb.mp4`. |
| Überwachter Ordner | Nimmt neue Videos aus einem Ordner auf. **Automatisch starten** wandelt sie auch gleich um. |
| Pause bei Akkubetrieb | Wartet, solange ein Laptop mit Akku läuft. Anfangs aus. |
| Neue Versionen melden | Fragt GitHub einmal pro Start. Anfangs an. |

### Erweitert: Übersicht

| Einstellung | Bedeutung |
| --- | --- |
| HandBrake-Voreinstellung | Lädt eine Voreinstellung von HandBrake oder aus einer `.json`-Datei als Ausgangspunkt. |
| Eigene Voreinstellungen | Speichert die jetzigen Einstellungen unter einem Namen. |
| Container | Die Dateiart. **MP4** (anfangs) läuft fast überall, **MKV** nimmt die meisten Arten von Spuren auf, **WebM** ist für Webseiten. |
| Für das Web optimiert | Eine MP4 kann starten, bevor sie ganz geladen ist. |
| Bild und Ton gleichzeitig beginnen | Lässt beides im selben Moment anfangen. |
| Kapitelmarken | Behält die Kapitel des Originals. |

### Erweitert: Bild & Filter

| Einstellung | Bedeutung |
| --- | --- |
| Größte Auflösung | Verkleinert größere Videos. **Quelle** behält die Größe. |
| Ausschnitt | Die Automatik entfernt schwarze Balken, **Keiner** behält das ganze Bild, **Eigener** nimmt eigene Zahlen. |
| Decomb | Entfernt die kammartigen Streifen alter Fernseh- und Camcorder-Aufnahmen. |
| Entrauschen | Glättet Bildrauschen und spart dabei Platz. **HQDN3D** ist schnell, **NLMeans** besser und langsam. Zu viel wirkt weich. |
| Schärfen | Macht Kanten klarer, mit **Unsharp** oder **LapSharp**. |

### Erweitert: Video

| Einstellung | Bedeutung |
| --- | --- |
| Encoder | Das Format und womit gerechnet wird. Namen mit **x264**, **x265** oder **SVT** nutzen den Prozessor: langsamer, aber bei gleicher Qualität kleiner. |
| Feste Qualität | Hält die Qualität gleich, die Größe schwankt. Meist die richtige Wahl. Der Text unter dem Regler sagt, welche Richtung besser ist. |
| Mittlere Bitrate | Hält die Größe vorhersehbar, die Qualität schwankt. In Kilobit pro Sekunde. |
| Vorgabe | Das Tempo des Encoders. Langsamer ergibt kleinere Dateien. |
| Abstimmung, Profil, Level | Für besonderes Material oder alte Abspielgeräte. Im Zweifel so lassen. |
| Bildrate | Wie die Quelle oder ein eigener Wert. **Höchstens** nimmt ihn als Obergrenze, **Konstant** hält ihn durchgehend. |
| Zusätzliche Encoder-Optionen, Zusatzoptionen | Für alle, die die Befehlszeile von HandBrake kennen. |

### Erweitert: Ton & Untertitel

| Einstellung | Bedeutung |
| --- | --- |
| Tonspuren | Eine Zeile pro Spur mit Codec, Bitrate, **Kanälen** und Abtastrate. **Unverändert (Auto)** kopiert den Ton. |
| Untertitel | Welche Spuren bleiben. **Ins Bild** schreibt sie fest ein, **Standard** schaltet sie beim Abspielen gleich an. Eine `.srt`-Datei lässt sich hinzufügen. |
| Sprachmodell | Für erstellte Untertitel: **Klein** (190 MB), **Mittel** (540 MB) oder **Groß (Turbo)** (570 MB). Größere machen weniger Fehler und brauchen länger. |
| Ins Englische übersetzen | Schreibt die Untertitel auf Englisch. Mit Groß (Turbo) nicht möglich. |
| Fest ins Bild schreiben | Macht die Untertitel zu einem Teil des Bildes. Sie lassen sich dann nicht ausschalten. |

## Gut zu wissen

- **Ersparnis schätzen:** Einen Ordner hinzufügen und unter der Liste **Ersparnis schätzen** drücken. Die App wandelt je drei Stücke von 10 Sekunden aus bis zu 12 Videos um und rechnet die übrigen hoch. Danach steht dort, wie viel kleiner alles würde, wie lange es dauert und welche der gemessenen Videos größer würden. **Genauer schätzen** misst 12 weitere. Die Schätzung gilt für das gewählte Ziel; andere Ziele lassen sich so vergleichen. Die Dauer enthält keine Untertitel. Originale werden nie gelöscht, der Platz wird also erst frei, wenn sie von Hand gelöscht werden.
- **Unter einer Größe:** 1 MB sind 1.000.000 Bytes. Die Bitrate wird aus der Länge berechnet, bei Bedarf sinken auch Ton und Auflösung. Vor dem Start steht, welche Videos schlecht aussehen werden oder zu lang sind. Eine zu groß geratene Datei wird noch einmal umgewandelt.
- **Untertitel:** Sie lassen sich beim Ansehen ein- und ausschalten; bei WebM liegt eine `.srt`-Datei daneben. Das Sprachmodell wird nach Rückfrage einmal geladen. Spracherkennung macht Fehler, vor allem bei Namen. Auf einem PC ist ein Prozessor mit AVX2 nötig (die meisten ab 2013).
- **Bearbeiten:** Bildausschnitt, Anfang und Ende gelten nur für diese Datei. Mit Ton können Anfang und Ende um ein, zwei Bilder abweichen.
- **Überwachter Ordner:** Neue Videos werden aufgenommen, sobald sie sich 10 Sekunden lang nicht ändern. Schon vorhandene Videos werden übersprungen.
- **Nach einem Neustart:** Unfertige Dateien stehen wieder in der Liste und warten auf den Start.
- **Speicherplatz:** Eine Zeile warnt, wenn das Laufwerk wahrscheinlich voll wird. Angehalten wird deshalb nichts.
- **Wenn fertig** (Erweitert): einen Ton abspielen, den Ordner öffnen oder den Computer in den Ruhezustand versetzen. Anfangs alles aus.
- **Sprache:** Die App folgt dem System; das Menü oben rechts ändert sie.

## Datenschutz

Videos verlassen den Computer nicht. Geladen wird nur das Sprachmodell für Untertitel, nach Rückfrage. Einmal
pro Start fragt die App GitHub nach einer neuen Version. Das lässt sich abschalten, und nichts wird von selbst
installiert. **Fehlerbericht kopieren** legt einen kurzen Text ohne Dateinamen und Ordner in die Zwischenablage. Von selbst
wird nichts gesendet.

## Lizenz

Copyright © 2026 JustSomeInu. Freie Software unter der [GNU General Public License](LICENSE), Version 3 oder neuer,
ohne jede Gewährleistung. Hinweise für Entwickler und zu enthaltenen Teilen anderer stehen in der [englischen Fassung](README.md).
