"""Default TV vocabulary. Keep protocol codes independent of the UI locale."""

TEXT = {
    'welcome': 'Vitajte späť',
    'intro': 'Prihláste sa pomocou účtu Kra.sk',
    'username': 'Používateľské meno',
    'password': 'Heslo',
    'login': 'Prihlásiť sa',
    'loading': 'Overujem prihlásenie…',
    'retryTitle': 'Dokončenie prihlásenia',
    'retry': 'Skúsiť znova',
    'profiles': 'Kto pozerá?',
    'firstViewer': 'Vytvorte prvý profil pre svoju knižnicu.',
    'add': '+   Pridať profil',
    'name': 'Meno profilu',
    'logout': 'Odhlásiť sa',
    'movies': 'Filmy',
    'series': 'Seriály',
    'library': 'Knižnica',
    'search': 'Hľadať',
    'searchTitle': 'Názov filmu alebo seriálu',
    'noResults': 'Nenašli sa žiadne tituly.',
    'emptyEpisodes': 'V tejto sérii zatiaľ nie sú žiadne epizódy.',
    'fetching': 'Načítavam…',
    'empty': 'Zatiaľ tu nie sú žiadne tituly.',
    'addSaved': '+   Pridať do kolekcie · {name}',
    'removeSaved': 'Uložené · {name}   −   Odstrániť z kolekcie',
    'addCollection': '+   Nová kolekcia',
    'collectionTitle': 'Názov novej kolekcie',
    'noSaved': 'V tejto kolekcii zatiaľ nič nie je.',
    'refresh': 'Obnoviť',
    'sources': 'Vyberte zdroj',
    'starting': 'Spúšťam prehrávanie…',
    'cached': 'Uložené výsledky',
}

ERRORS = {
    'no_stream': 'Pre tento titul nie je dostupný pôvodný zdroj.',
    'unsupported': 'Táto položka sa nedá otvoriť.',
    'helper': 'SC Helper nedokázal otvoriť tento zdroj.',
    'playback': 'Prehrávanie sa nepodarilo spustiť. Skúste iný zdroj.',
    'credentials': 'Zadajte meno aj heslo.',
    'login': 'Prihlásenie zlyhalo. Skontrolujte meno a heslo.',
    'expired': 'Platnosť prihlásenia vypršala. Prihláste sa znova.',
    'inactive': 'Predplatné nie je aktívne. Obnovte ho na Kra.sk.',
    'backup': 'Zálohu sc.json na Kra.sk sa nepodarilo overiť. Skontrolujte ju vo svojom účte.',
    'access': 'Skontrolujte schválenie prístupu do Stream Cinema.',
    'wait': 'Príliš veľa požiadaviek. Skúste to znova o {seconds} s.',
    'network': 'Pripojenie zlyhalo. Skontrolujte sieť a skúste to znova.',
    'status': 'Služba je dočasne nedostupná. Skúste to neskôr.',
    'response': 'Neočakávaná odpoveď služby. Skúste to neskôr.',
    'query': 'Zadajte názov do 100 znakov.',
    'profile': 'Skontrolujte prístup k miestnemu úložisku.',
    'busy': 'Účet už používa iné okno. Zatvorte ho a skúste to znova.',
    'collection_name': 'Zvoľte jedinečný názov kolekcie s dĺžkou 1 až 32 znakov.',
    'library_changed': 'Knižnica sa zmenila. Vyberte kolekciu znova.',
    'profile_name': 'Zvoľte jedinečné meno s dĺžkou 1 až 24 znakov.',
    'agent': 'Skontrolujte nastavenie klienta Stream Cinema.',
    'service': 'Miestna služba Stream Cinema je nedostupná.',
}


def plain(value):
    # Display user/provider text literally, never as Kodi formatting or actions.
    return value.replace('[', '［').replace(']', '］')


def message(reply):
    error = reply.get('error')
    if not error:
        return ''
    return ERRORS.get(error, ERRORS['response']).format(seconds=reply.get('seconds', 0))
