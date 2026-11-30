/**
 * MacLua in-Steam Injected Client UI
 * - Inietta un quadratino con il logo di MacLua affianco al blocco del carrello nello Store di Steam.
 * - Cliccando il quadratino si apre un popup di impostazioni completo (scelta database, chiave Morrenus, auto-update, riparazione manifest, libreria).
 * - Sulle pagine /app/<id> inietta il pulsante pulito "Aggiungi con MacLua" / "Gioca con MacLua" accanto a "Hub della Comunità".
 * - Usa il canale bidirezionale CDP RPC per comunicare stabilmente con MacLua senza blocchi di mixed-content.
 */
(function () {
  if (typeof location === "undefined" || location.hostname !== "store.steampowered.com") {
    return;
  }

  const MACLUA_ICON_B64 = "data:image/png;base64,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";

  window.__MacLuaRPC = window.__MacLuaRPC || { id: 0, pending: {}, responses: {} };

  // 1. Comunicazione infallibile tramite CDP RPC
  async function api(path, method = "GET", data = null) {
    return new Promise((resolve) => {
      const reqId = String(++window.__MacLuaRPC.id);
      window.__MacLuaRPC.pending[reqId] = { path, method, data };
      const start = Date.now();
      const timer = setInterval(() => {
        if (window.__MacLuaRPC.responses && window.__MacLuaRPC.responses[reqId] !== undefined) {
          clearInterval(timer);
          const r = window.__MacLuaRPC.responses[reqId];
          delete window.__MacLuaRPC.responses[reqId];
          resolve(r);
        } else if (Date.now() - start > 30000) {
          clearInterval(timer);
          delete window.__MacLuaRPC.pending[reqId];
          resolve({ ok: false, error: t("bridgeTimeout") });
        }
      }, 50);
    });
  }

  function escapeHtml(value) {
    return String(value == null ? "" : value)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  // 2. Notifiche Toast
  function showToast(title, msg, progress = null) {
    let toast = document.getElementById("maclua-toast");
    if (!toast) {
      toast = document.createElement("div");
      toast.id = "maclua-toast";
      toast.className = "maclua-toast";
      document.body.appendChild(toast);
    }
    let progHtml = "";
    if (progress !== null) {
      progHtml = `
        <div class="maclua-progress-bar">
          <div class="maclua-progress-fill" style="width: ${Math.round(progress * 100)}%;"></div>
        </div>
      `;
    }
    toast.innerHTML = `
      <div style="font-weight: 700; color: #38bdf8; margin-bottom: 4px;">${escapeHtml(title)}</div>
      <div style="font-size: 12px; color: #cbd5e1;">${escapeHtml(msg)}</div>
      ${progHtml}
    `;
    clearTimeout(toast._timeout);
    if (progress === null || progress >= 1.0) {
      toast._timeout = setTimeout(() => {
        if (toast) toast.remove();
      }, 4500);
    }
  }

  const I18N = {
    en: {
      title: "MacLua Settings",
      language: "Language",
      sources: "Manifest Sources & Smart Selection",
      srcAuto: "Auto Smart (Latest Version: Sushi + Ryuu + Hubcap + Morrenus)",
      srcSushi: "Sushi (GitHub Raw - Free / Mostly Windows)",
      srcRyuu: "Ryuu (Public DB - Free)",
      srcHubcap: "Hubcap (hubcapmanifest.com - Hubcap Key)",
      srcMorrenus: "Morrenus (manifest.morrenus.xyz - Morrenus Key)",
      hubcapKey: "Hubcap API Key",
      morrenusKey: "Morrenus API Key",
      hubcapKeyPlaceholder: "smm_... (Hubcap)",
      morrenusKeyPlaceholder: "key... (Morrenus)",
      morrenusUrl: "Morrenus Server URL (optional)",
      winCompatSection: "Windows Games & NotProton (macOS)",
      preferFex: "Prefer FEX over Rosetta (Apple Silicon macOS 26+)",
      preferFexSub: "Rosetta is recommended by NotProton as default; enable FEX for ARM64-native translation.",
      installNotProton: "Install NotProton (GPLv3)",
      installingNotProton: "Installing NotProton...",
      openNotProton: "Open NotProton",
      notprotonLoading: "Detecting Mac hardware & CrossOver...",
      maintenance: "Maintenance",
      repairBtn: "🧹 Repair Steam Library",
      restartBtn: "↻ Restart Steam",
      managedGames: "Managed Games in Library",
      loadingGames: "Loading games...",
      noGames: "No managed games found.",
      installed: "Installed",
      remove: "Remove",
      close: "Close",
      save: "Save Settings",
      saving: "Saving...",
      saved: "✓ Settings saved successfully!",
      saveError: "Error saving settings.",
      cleaning: "Repairing Steam Library...",
      cleaned: "✓ Steam Library repaired successfully!",
      restarting: "Restarting Steam...",
      removedGame: "Removed {name} from MacLua.",
      removeError: "Error removing game.",
      addBtn: "Add with MacLua",
      adding: "Adding with MacLua...",
      addedBtn: "✓ Added with MacLua",
      playBtn: "▶ Play with MacLua",
      removeBtnHeader: "✕ Remove from MacLua",
      removing: "Removing...",
      addedToast: "Game added successfully{src}! Restart Steam to see it in Library.",
      alreadyAddedToast: "Game already added to MacLua. You can install it from Steam Library!",
      restartHeaderBtn: "↻ Restart Steam",
      updateGame: "Update",
      updatingGame: "Updating...",
      updatedToast: "✓ In-place update started for {name}!",
      updateDone: "✓ {name} updated to the latest available version!",
      updatePending: "Update not yet available on public sources: MacLua will retry automatically.",
      updateErrorT: "Update failed.",
      updatePendingBadge: "update pending",
      updatingBadge: "updating...",
      upToDate: "up to date",
      missingMacKeyBadge: "missing macOS key",
      missingMacKeyToast: "⚠ Windows manifest loaded (missing macOS depot {depots}). Configure NotProton or add a Hubcap/Morrenus key.",
      winModalTitle: "Warning: Windows Manifest Detected",
      winModalDesc: "You are installing a Windows manifest for {name} (source: {source}). Windows games require a compatibility layer to run on macOS.",
      winModalNativeTip: "This game also has a native macOS version, but the available source only included Windows depots. You can add a Hubcap or Morrenus API key in Settings for macOS depots, or run the Windows build below.",
      winModalAutoBtn: "⚡ Auto-Configure NotProton for this Game",
      winModalConfiguring: "Configuring NotProton...",
      winModalConfiguredOk: "✓ NotProton configured ({tool})! Restart Steam to download & play the Windows version.",
      winModalNoCrossoverTitle: "CrossOver not detected on this Mac",
      winModalNoCrossoverDesc: "NotProton requires CrossOver 26.3 or CrossOver Preview (14-day free trial available). Without CrossOver, you can use one of these free open-source alternatives for macOS (including projects credited in NotProton's repo):",
      winModalOpenLink: "Open",
      winModalOpenSettings: "API Keys / Settings",
      winModalContinue: "Keep Windows Manifest",
      winBadge: "Windows",
      winSetupBtn: "NotProton",
      winManifestTooltip: "Windows Manifest",
      hwDetectedTitle: "Detected Mac Hardware",
      cxDetected: "✓ CrossOver detected",
      cxMissing: "CrossOver not installed",
      cxTrialBtn: "CrossOver (14-day Trial)",
      npActive: "✓ NotProton active",
      npInstalled: "NotProton installed",
      npInstalledSetup: "NotProton installed (setup)",
      npNotInstalled: "NotProton not installed",
      npReadyInstall: "NotProton ready to install",
      npLicenseNotice: "NotProton is an external open-source companion app licensed under GPLv3 + Valve Steamworks SDK License (not bundled inside MIT-licensed MacLua). MacLua downloads it from official releases and configures Steam automatically.",
      npConfigErr: "Failed to configure NotProton.",
      npInstallErr: "Failed to download or install NotProton.",
      npAlreadyInstalled: "NotProton.app is already installed on this Mac.",
      npInstalledOk: "NotProton.app installed in ~/Applications. Complete the CrossOver runner setup in NotProton and restart Steam.",
      npCfgDeployed: "CompatToolMapping set to '{tool}' ({flavor}) for app {appid}. Restart Steam to download and play the Windows version with NotProton.",
      npCfgNeedsApp: "CompatToolMapping set to '{tool}' for app {appid}. Open NotProton to finish patching your CrossOver runner, then restart Steam.",
      npCfgPrepared: "CompatToolMapping prepared for '{tool}' (app {appid}). Install NotProton (GPLv3) with CrossOver 26.3 / Preview to enable Steam Play on macOS.",
      freeAltsDetected: "Detected free alternatives: {alts}",
      freeAltsHint: "Free alternatives: Kegworks/Sikarugir, Whisky, Heroic, Mythic (plus Kaon/Neutron credited in NotProton)",
      hwReasonIntel: "Intel Mac ({chip}) detected: NotProton targets Apple Silicon. Use CrossOver directly or a free alternative (Kegworks / Wine).",
      hwReasonUnsupportedOs: "macOS {os} detected: NotProton requires macOS 15+ (Sequoia) for Rosetta or macOS 26+ (Tahoe) for FEX.",
      hwReasonFexInstalled: "{chip} (macOS {os}) supports native ARM64 FEX: selected '{display}' for maximum performance.",
      hwReasonRosettaInstalled: "{chip} (macOS {os}): selected '{display}' (Rosetta is recommended by NotProton for best compatibility).",
      hwReasonToolInstalled: "{chip} (macOS {os}): selected installed NotProton tool '{display}'.",
      hwReasonFexAndRosetta: "{chip} ({ram} GB RAM, macOS {os}) supports both Rosetta and FEX: recommended mode '{flavor}'.",
      hwReasonRosettaOnly: "{chip} ({ram} GB RAM, macOS {os}): optimal mode is Rosetta (FEX requires macOS 26+).",
      altName_kegworks: "Kegworks / Sikarugir",
      altDesc_kegworks: "100% free open-source wrapper based on Wine + Apple GPTK/D3DMetal (no CrossOver required).",
      altName_whisky: "Whisky",
      altDesc_whisky: "Free open-source wrapper with a native macOS UI and Apple Game Porting Toolkit.",
      altName_heroic: "Heroic Games Launcher",
      altDesc_heroic: "Free open-source launcher with built-in Wine/GPTK support for Windows games.",
      altName_mythic: "Mythic",
      altDesc_mythic: "Free open-source macOS game launcher powered by Apple Game Porting Toolkit.",
      altName_wine: "Wine (Homebrew)",
      altDesc_wine: "Free Wine runtime via terminal (`brew install --cask wine-stable`).",
      altName_kaon: "Kaon (credited in NotProton)",
      altDesc_kaon: "Open-source project credited in NotProton's README with similar goals for Steam Play on macOS.",
      altName_neutron: "Neutron (credited in NotProton)",
      altDesc_neutron: "Alternative open-source project credited in NotProton's README to run Windows Steam games on macOS.",
      bridgeTimeout: "Timeout: unable to reach the MacLua bridge.",
      bridgeOffline: "MacLua bridge is offline.",
    },
    it: {
      title: "MacLua Impostazioni",
      language: "Lingua",
      sources: "Sorgenti Manifest e Selezione Intelligente",
      srcAuto: "Auto Smart (Versione più recente: Sushi + Ryuu + Hubcap + Morrenus)",
      srcSushi: "Sushi (GitHub Raw - Gratuito / Solo Windows)",
      srcRyuu: "Ryuu (Database Pubblico - Gratuito)",
      srcHubcap: "Hubcap (hubcapmanifest.com - Chiave Hubcap)",
      srcMorrenus: "Morrenus (manifest.morrenus.xyz - Chiave Morrenus)",
      hubcapKey: "Chiave API Hubcap",
      morrenusKey: "Chiave API Morrenus",
      hubcapKeyPlaceholder: "smm_... (Hubcap)",
      morrenusKeyPlaceholder: "chiave... (Morrenus)",
      morrenusUrl: "URL Server Morrenus (opzionale)",
      winCompatSection: "Giochi Windows & NotProton (macOS)",
      preferFex: "Preferisci FEX rispetto a Rosetta (Apple Silicon macOS 26+)",
      preferFexSub: "Rosetta è consigliato da NotProton come predefinito; attiva FEX per la traduzione ARM64.",
      installNotProton: "Installa NotProton (GPLv3)",
      installingNotProton: "Installazione NotProton...",
      openNotProton: "Apri NotProton",
      notprotonLoading: "Rilevamento hardware Mac e CrossOver...",
      maintenance: "Manutenzione",
      repairBtn: "🧹 Ripara Libreria Steam",
      restartBtn: "↻ Riavvia Steam",
      managedGames: "Giochi Gestiti nella Libreria",
      loadingGames: "Caricamento giochi...",
      noGames: "Nessun gioco gestito trovato.",
      installed: "Installato",
      remove: "Rimuovi",
      close: "Chiudi",
      save: "Salva Impostazioni",
      saving: "Salvataggio...",
      saved: "✓ Impostazioni salvate con successo!",
      saveError: "Errore durante il salvataggio.",
      cleaning: "Riparazione libreria in corso...",
      cleaned: "✓ Libreria Steam riparata con successo!",
      restarting: "Riavvio di Steam in corso...",
      removedGame: "Rimosso {name} da MacLua.",
      removeError: "Errore durante la rimozione.",
      addBtn: "Aggiungi con MacLua",
      adding: "Aggiunta in corso...",
      addedBtn: "✓ Aggiunto con MacLua",
      playBtn: "▶ Gioca con MacLua",
      removeBtnHeader: "✕ Rimuovi da MacLua",
      removing: "Rimozione in corso...",
      addedToast: "Gioco aggiunto con successo{src}! Riavvia Steam per vederlo nella Libreria.",
      alreadyAddedToast: "Gioco già aggiunto a MacLua. Puoi scaricarlo direttamente dalla Libreria!",
      restartHeaderBtn: "↻ Riavvia Steam",
      updateGame: "Aggiorna",
      updatingGame: "Aggiornamento...",
      updatedToast: "✓ Aggiornamento in-place avviato per {name}!",
      updateDone: "✓ {name} aggiornato all'ultima versione disponibile!",
      updatePending: "Aggiornamento non ancora disponibile sulle sorgenti pubbliche: MacLua riprova da sola.",
      updateErrorT: "Aggiornamento non riuscito.",
      updatePendingBadge: "aggiornamento in attesa",
      updatingBadge: "aggiornamento...",
      upToDate: "aggiornato",
      missingMacKeyBadge: "chiave macOS mancante",
      missingMacKeyToast: "⚠ Manifest Windows rilevato (depot macOS mancante: {depots}). Configura NotProton oppure aggiungi una chiave Hubcap/Morrenus.",
      winModalTitle: "Avviso: Stai installando un Manifest Windows",
      winModalDesc: "Il manifest selezionato per {name} (sorgente: {source}) è la versione Windows. Su macOS i titoli Windows richiedono un layer di compatibilità.",
      winModalNativeTip: "Questo gioco esiste anche nativamente per macOS, ma la sorgente usata aveva solo i depot Windows. Puoi inserire una chiave Hubcap o Morrenus nelle Impostazioni per i depot macOS, oppure eseguirlo in versione Windows con le opzioni qui sotto.",
      winModalAutoBtn: "⚡ Configura NotProton automaticamente",
      winModalConfiguring: "Configurazione NotProton...",
      winModalConfiguredOk: "✓ NotProton configurato ({tool})! Riavvia Steam per scaricare e giocare in versione Windows.",
      winModalNoCrossoverTitle: "CrossOver non rilevato su questo Mac",
      winModalNoCrossoverDesc: "NotProton richiede CrossOver 26.3 o CrossOver Preview (prova gratuita 14 giorni). Se non hai CrossOver, puoi usare gratuitamente una di queste alternative open-source per macOS (inclusi i progetti citati nella repo di NotProton):",
      winModalOpenLink: "Apri",
      winModalOpenSettings: "Impostazioni / Chiavi",
      winModalContinue: "Continua (Manifest Windows)",
      winBadge: "Windows",
      winSetupBtn: "NotProton",
      winManifestTooltip: "Manifest Windows",
      hwDetectedTitle: "Hardware Mac rilevato",
      cxDetected: "✓ CrossOver rilevato",
      cxMissing: "CrossOver assente",
      cxTrialBtn: "CrossOver (Prova 14g)",
      npActive: "✓ NotProton attivo",
      npInstalled: "NotProton installato",
      npInstalledSetup: "NotProton installato (setup)",
      npNotInstalled: "NotProton non installato",
      npReadyInstall: "NotProton pronto per l'installazione",
      npLicenseNotice: "NotProton è un companion open-source esterno con licenza GPLv3 + Valve Steamworks SDK License (non incluso nel codice MIT di MacLua). MacLua lo scarica dalle release ufficiali e configura Steam automaticamente.",
      npConfigErr: "Errore durante la configurazione di NotProton.",
      npInstallErr: "Download o installazione di NotProton fallita.",
      npAlreadyInstalled: "NotProton.app è già installato su questo Mac.",
      npInstalledOk: "NotProton.app installato in ~/Applications. Completa l'attivazione del runner CrossOver in NotProton e riavvia Steam.",
      npCfgDeployed: "CompatToolMapping impostato su '{tool}' ({flavor}) per app {appid}. Riavvia Steam per scaricare e avviare il gioco Windows con NotProton.",
      npCfgNeedsApp: "CompatToolMapping impostato su '{tool}' per app {appid}. Apri NotProton per completare la patch del runner CrossOver, poi riavvia Steam.",
      npCfgPrepared: "CompatToolMapping preparato su '{tool}' per app {appid}. Installa NotProton (GPLv3) con CrossOver 26.3 / Preview per attivare Steam Play su macOS.",
      freeAltsDetected: "Alternative gratuite rilevate: {alts}",
      freeAltsHint: "Alternative gratuite: Kegworks/Sikarugir, Whisky, Heroic, Mythic (e Kaon/Neutron citati in NotProton)",
      hwReasonIntel: "Mac Intel ({chip}) rilevato: NotProton è progettato per Apple Silicon. Usa CrossOver diretto oppure un'alternativa gratuita (Kegworks / Wine).",
      hwReasonUnsupportedOs: "macOS {os} rilevato: NotProton richiede macOS 15+ (Sequoia) per Rosetta o macOS 26+ (Tahoe) per FEX.",
      hwReasonFexInstalled: "{chip} (macOS {os}) supporta FEX nativo ARM64: selezionato '{display}' per massime prestazioni.",
      hwReasonRosettaInstalled: "{chip} (macOS {os}): selezionato '{display}' (Rosetta è consigliato da NotProton per la massima compatibilità).",
      hwReasonToolInstalled: "{chip} (macOS {os}): selezionato tool NotProton installato '{display}'.",
      hwReasonFexAndRosetta: "{chip} ({ram} GB RAM, macOS {os}) supporta sia Rosetta che FEX: configurazione consigliata '{flavor}'.",
      hwReasonRosettaOnly: "{chip} ({ram} GB RAM, macOS {os}): configurazione ottimale Rosetta (FEX richiede macOS 26+).",
      altName_kegworks: "Kegworks / Sikarugir",
      altDesc_kegworks: "Alternativa 100% gratuita e open-source basata su Wine + Apple GPTK/D3DMetal (senza CrossOver).",
      altName_whisky: "Whisky",
      altDesc_whisky: "Wrapper gratuito open-source con interfaccia macOS nativa e Apple Game Porting Toolkit.",
      altName_heroic: "Heroic Games Launcher",
      altDesc_heroic: "Launcher gratuito open-source con supporto Wine/GPTK integrato per giochi Windows.",
      altName_mythic: "Mythic",
      altDesc_mythic: "Launcher macOS gratuito open-source basato su Apple Game Porting Toolkit.",
      altName_wine: "Wine (Homebrew)",
      altDesc_wine: "Runtime Wine gratuito da terminale (`brew install --cask wine-stable`).",
      altName_kaon: "Kaon (citato in NotProton)",
      altDesc_kaon: "Progetto open-source citato nel README di NotProton con obiettivi simili per Steam Play su macOS.",
      altName_neutron: "Neutron (citato in NotProton)",
      altDesc_neutron: "Progetto open-source alternativo citato nel README di NotProton per eseguire titoli Windows da Steam su macOS.",
      bridgeTimeout: "Timeout: impossibile comunicare con il bridge MacLua.",
      bridgeOffline: "Bridge MacLua offline.",
    },
    de: {
      title: "MacLua Einstellungen",
      language: "Sprache",
      sources: "Manifest-Quellen & Smart-Auswahl",
      srcAuto: "Auto Smart (Neueste Version: Sushi + Ryuu + Hubcap + Morrenus)",
      srcSushi: "Sushi (GitHub Raw - Kostenlos / Meist Windows)",
      srcRyuu: "Ryuu (Öffentliche DB - Kostenlos)",
      srcHubcap: "Hubcap (hubcapmanifest.com - Hubcap-Schlüssel)",
      srcMorrenus: "Morrenus (manifest.morrenus.xyz - Morrenus-Schlüssel)",
      hubcapKey: "Hubcap API-Schlüssel",
      morrenusKey: "Morrenus API-Schlüssel",
      hubcapKeyPlaceholder: "smm_... (Hubcap)",
      morrenusKeyPlaceholder: "Schlüssel... (Morrenus)",
      morrenusUrl: "Morrenus Server-URL (optional)",
      winCompatSection: "Windows-Spiele & NotProton (macOS)",
      preferFex: "FEX gegenüber Rosetta bevorzugen (Apple Silicon macOS 26+)",
      preferFexSub: "Rosetta wird von NotProton standardmäßig empfohlen; aktiviere FEX für native ARM64-Übersetzung.",
      installNotProton: "NotProton installieren (GPLv3)",
      installingNotProton: "Installiere NotProton...",
      openNotProton: "NotProton öffnen",
      notprotonLoading: "Erkenne Mac-Hardware & CrossOver...",
      maintenance: "Wartung",
      repairBtn: "🧹 Steam-Bibliothek reparieren",
      restartBtn: "↻ Steam neu starten",
      managedGames: "Verwaltete Spiele in der Bibliothek",
      loadingGames: "Spiele werden geladen...",
      noGames: "Keine verwalteten Spiele gefunden.",
      installed: "Installiert",
      remove: "Entfernen",
      close: "Schließen",
      save: "Einstellungen speichern",
      saving: "Speichern...",
      saved: "✓ Einstellungen erfolgreich gespeichert!",
      saveError: "Fehler beim Speichern der Einstellungen.",
      cleaning: "Steam-Bibliothek wird repariert...",
      cleaned: "✓ Steam-Bibliothek erfolgreich repariert!",
      restarting: "Steam wird neu gestartet...",
      removedGame: "{name} aus MacLua entfernt.",
      removeError: "Fehler beim Entfernen des Spiels.",
      addBtn: "Mit MacLua hinzufügen",
      adding: "Wird hinzugefügt...",
      addedBtn: "✓ Mit MacLua hinzugefügt",
      playBtn: "▶ Mit MacLua spielen",
      removeBtnHeader: "✕ Aus MacLua entfernen",
      removing: "Wird entfernt...",
      addedToast: "Spiel erfolgreich hinzugefügt{src}! Steam neu starten, um es in der Bibliothek zu sehen.",
      alreadyAddedToast: "Spiel bereits zu MacLua hinzugefügt. Sie können es aus der Steam-Bibliothek installieren!",
      restartHeaderBtn: "↻ Steam neu starten",
      updateGame: "Aktualisieren",
      updatingGame: "Aktualisiere...",
      updatedToast: "✓ In-Place-Update gestartet für {name}!",
      updateDone: "✓ {name} auf die neueste verfügbare Version aktualisiert!",
      updatePending: "Update noch nicht auf öffentlichen Quellen verfügbar: MacLua versucht es automatisch erneut.",
      updateErrorT: "Update fehlgeschlagen.",
      updatePendingBadge: "Update ausstehend",
      updatingBadge: "Aktualisiere...",
      upToDate: "aktuell",
      missingMacKeyBadge: "macOS-Schlüssel fehlt",
      missingMacKeyToast: "⚠ Windows-Manifest geladen (macOS-Depot {depots} fehlt). Konfiguriere NotProton oder füge einen Hubcap-/Morrenus-Schlüssel hinzu.",
      winModalTitle: "Warnung: Windows-Manifest erkannt",
      winModalDesc: "Du installierst ein Windows-Manifest für {name} (Quelle: {source}). Windows-Spiele benötigen auf macOS eine Kompatibilitätsschicht.",
      winModalNativeTip: "Dieses Spiel hat auch eine native macOS-Version, aber die verfügbare Quelle enthielt nur Windows-Depots. Du kannst in den Einstellungen einen Hubcap- oder Morrenus-API-Schlüssel für macOS-Depots hinzufügen oder unten die Windows-Version ausführen.",
      winModalAutoBtn: "⚡ NotProton automatisch konfigurieren",
      winModalConfiguring: "Konfiguriere NotProton...",
      winModalConfiguredOk: "✓ NotProton konfiguriert ({tool})! Starte Steam neu, um die Windows-Version herunterzuladen und zu spielen.",
      winModalNoCrossoverTitle: "CrossOver auf diesem Mac nicht gefunden",
      winModalNoCrossoverDesc: "NotProton benötigt CrossOver 26.3 oder CrossOver Preview (14 Tage kostenlos testen). Ohne CrossOver kannst du eine dieser kostenlosen Open-Source-Alternativen für macOS nutzen (einschließlich der im NotProton-Repo genannten Projekte):",
      winModalOpenLink: "Öffnen",
      winModalOpenSettings: "API-Schlüssel / Einstellungen",
      winModalContinue: "Windows-Manifest behalten",
      winBadge: "Windows",
      winSetupBtn: "NotProton",
      winManifestTooltip: "Windows-Manifest",
      hwDetectedTitle: "Erkannte Mac-Hardware",
      cxDetected: "✓ CrossOver erkannt",
      cxMissing: "CrossOver nicht installiert",
      cxTrialBtn: "CrossOver (14-Tage-Test)",
      npActive: "✓ NotProton aktiv",
      npInstalled: "NotProton installiert",
      npInstalledSetup: "NotProton installiert (Einrichtung)",
      npNotInstalled: "NotProton nicht installiert",
      npReadyInstall: "NotProton bereit zur Installation",
      npLicenseNotice: "NotProton ist eine externe Open-Source-Begleit-App unter GPLv3 + Valve Steamworks SDK License (nicht im MIT-Code von MacLua enthalten). MacLua lädt sie von offiziellen Releases herunter und konfiguriert Steam automatisch.",
      npConfigErr: "Fehler bei der NotProton-Konfiguration.",
      npInstallErr: "Download oder Installation von NotProton fehlgeschlagen.",
      npAlreadyInstalled: "NotProton.app ist bereits auf diesem Mac installiert.",
      npInstalledOk: "NotProton.app in ~/Applications installiert. Schließe die Einrichtung des CrossOver-Runners in NotProton ab und starte Steam neu.",
      npCfgDeployed: "CompatToolMapping auf '{tool}' ({flavor}) für App {appid} gesetzt. Starte Steam neu, um die Windows-Version mit NotProton herunterzuladen und zu starten.",
      npCfgNeedsApp: "CompatToolMapping auf '{tool}' für App {appid} gesetzt. Öffne NotProton, um den CrossOver-Runner fertig zu patchen, und starte Steam neu.",
      npCfgPrepared: "CompatToolMapping für '{tool}' (App {appid}) vorbereitet. Installiere NotProton (GPLv3) mit CrossOver 26.3 / Preview, um Steam Play auf macOS zu aktivieren.",
      freeAltsDetected: "Erkannte kostenlose Alternativen: {alts}",
      freeAltsHint: "Kostenlose Alternativen: Kegworks/Sikarugir, Whisky, Heroic, Mythic (sowie Kaon/Neutron aus dem NotProton-Repo)",
      hwReasonIntel: "Intel-Mac ({chip}) erkannt: NotProton ist für Apple Silicon konzipiert. Nutze CrossOver direkt oder eine kostenlose Alternative (Kegworks / Wine).",
      hwReasonUnsupportedOs: "macOS {os} erkannt: NotProton erfordert macOS 15+ (Sequoia) für Rosetta oder macOS 26+ (Tahoe) für FEX.",
      hwReasonFexInstalled: "{chip} (macOS {os}) unterstützt natives ARM64-FEX: '{display}' für maximale Leistung ausgewählt.",
      hwReasonRosettaInstalled: "{chip} (macOS {os}): '{display}' ausgewählt (Rosetta wird von NotProton für beste Kompatibilität empfohlen).",
      hwReasonToolInstalled: "{chip} (macOS {os}): installiertes NotProton-Tool '{display}' ausgewählt.",
      hwReasonFexAndRosetta: "{chip} ({ram} GB RAM, macOS {os}) unterstützt Rosetta und FEX: empfohlener Modus '{flavor}'.",
      hwReasonRosettaOnly: "{chip} ({ram} GB RAM, macOS {os}): optimaler Modus ist Rosetta (FEX erfordert macOS 26+).",
      altName_kegworks: "Kegworks / Sikarugir",
      altDesc_kegworks: "100 % kostenlose Open-Source-Alternative auf Basis von Wine + Apple GPTK/D3DMetal (ohne CrossOver).",
      altName_whisky: "Whisky",
      altDesc_whisky: "Kostenloser Open-Source-Wrapper mit nativer macOS-Oberfläche und Apple Game Porting Toolkit.",
      altName_heroic: "Heroic Games Launcher",
      altDesc_heroic: "Kostenloser Open-Source-Launcher mit integrierter Wine-/GPTK-Unterstützung für Windows-Spiele.",
      altName_mythic: "Mythic",
      altDesc_mythic: "Kostenloser Open-Source-Spielelauncher für macOS auf Basis von Apple Game Porting Toolkit.",
      altName_wine: "Wine (Homebrew)",
      altDesc_wine: "Kostenlose Wine-Laufzeit über das Terminal (`brew install --cask wine-stable`).",
      altName_kaon: "Kaon (in NotProton erwähnt)",
      altDesc_kaon: "Im NotProton-README erwähntes Open-Source-Projekt mit ähnlichen Zielen für Steam Play auf macOS.",
      altName_neutron: "Neutron (in NotProton erwähnt)",
      altDesc_neutron: "Im NotProton-README erwähntes alternatives Open-Source-Projekt zum Ausführen von Windows-Steam-Spielen auf macOS.",
      bridgeTimeout: "Zeitüberschreitung: Keine Verbindung zur MacLua-Bridge möglich.",
      bridgeOffline: "MacLua-Bridge ist offline.",
    },
    es: {
      title: "MacLua Ajustes",
      language: "Idioma",
      sources: "Fuentes de Manifest y Selección Inteligente",
      srcAuto: "Auto Smart (Última versión: Sushi + Ryuu + Hubcap + Morrenus)",
      srcSushi: "Sushi (GitHub Raw - Gratis / Mayormente Windows)",
      srcRyuu: "Ryuu (DB Pública - Gratis)",
      srcHubcap: "Hubcap (hubcapmanifest.com - Clave Hubcap)",
      srcMorrenus: "Morrenus (manifest.morrenus.xyz - Clave Morrenus)",
      hubcapKey: "Clave API Hubcap",
      morrenusKey: "Clave API Morrenus",
      hubcapKeyPlaceholder: "smm_... (Hubcap)",
      morrenusKeyPlaceholder: "clave... (Morrenus)",
      morrenusUrl: "URL del servidor Morrenus (opcional)",
      winCompatSection: "Juegos de Windows y NotProton (macOS)",
      preferFex: "Preferir FEX sobre Rosetta (Apple Silicon macOS 26+)",
      preferFexSub: "NotProton recomienda Rosetta por defecto; activa FEX para traducción nativa ARM64.",
      installNotProton: "Instalar NotProton (GPLv3)",
      installingNotProton: "Instalando NotProton...",
      openNotProton: "Abrir NotProton",
      notprotonLoading: "Detectando hardware Mac y CrossOver...",
      maintenance: "Mantenimiento",
      repairBtn: "🧹 Reparar Biblioteca de Steam",
      restartBtn: "↻ Reiniciar Steam",
      managedGames: "Juegos Administrados en la Biblioteca",
      loadingGames: "Cargando juegos...",
      noGames: "No se encontraron juegos administrados.",
      installed: "Instalado",
      remove: "Eliminar",
      close: "Cerrar",
      save: "Guardar Ajustes",
      saving: "Guardando...",
      saved: "✓ ¡Ajustes guardados con éxito!",
      saveError: "Error al guardar los ajustes.",
      cleaning: "Reparando biblioteca de Steam...",
      cleaned: "✓ ¡Biblioteca de Steam reparada con éxito!",
      restarting: "Reiniciando Steam...",
      removedGame: "Se ha eliminado {name} de MacLua.",
      removeError: "Error al eliminar el juego.",
      addBtn: "Añadir con MacLua",
      adding: "Añadiendo...",
      addedBtn: "✓ Añadido con MacLua",
      playBtn: "▶ Jugar con MacLua",
      removeBtnHeader: "✕ Eliminar de MacLua",
      removing: "Eliminando...",
      addedToast: "¡Juego añadido con éxito{src}! Reinicia Steam para verlo en la Biblioteca.",
      alreadyAddedToast: "¡Juego ya añadido a MacLua. Puedes instalarlo desde la Biblioteca de Steam!",
      restartHeaderBtn: "↻ Reiniciar Steam",
      updateGame: "Actualizar",
      updatingGame: "Actualizando...",
      updatedToast: "✓ ¡Actualización in-place iniciada para {name}!",
      updateDone: "✓ ¡{name} actualizado a la última versión disponible!",
      updatePending: "Actualización aún no disponible en fuentes públicas: MacLua lo reintentará automáticamente.",
      updateErrorT: "Error en la actualización.",
      updatePendingBadge: "actualización pendiente",
      updatingBadge: "actualizando...",
      upToDate: "actualizado",
      missingMacKeyBadge: "falta clave macOS",
      missingMacKeyToast: "⚠ Manifest de Windows cargado (falta depot macOS {depots}). Configura NotProton o añade una clave API de Hubcap/Morrenus.",
      winModalTitle: "Aviso: Manifest de Windows detectado",
      winModalDesc: "Estás instalando un manifest de Windows para {name} (fuente: {source}). Los juegos de Windows necesitan una capa de compatibilidad en macOS.",
      winModalNativeTip: "Este juego también tiene una versión nativa para macOS, pero la fuente usada solo incluía depósitos de Windows. Puedes añadir una clave API de Hubcap o Morrenus en Ajustes para los depósitos de macOS, o ejecutar la versión de Windows abajo.",
      winModalAutoBtn: "⚡ Configurar NotProton automáticamente",
      winModalConfiguring: "Configurando NotProton...",
      winModalConfiguredOk: "✓ ¡NotProton configurado ({tool})! Reinicia Steam para descargar y jugar la versión de Windows.",
      winModalNoCrossoverTitle: "CrossOver no detectado en este Mac",
      winModalNoCrossoverDesc: "NotProton requiere CrossOver 26.3 o CrossOver Preview (prueba gratuita de 14 días). Sin CrossOver, puedes usar una de estas alternativas gratuitas y de código abierto para macOS (incluidos los proyectos citados en el repo de NotProton):",
      winModalOpenLink: "Abrir",
      winModalOpenSettings: "Claves API / Ajustes",
      winModalContinue: "Mantener Manifest Windows",
      winBadge: "Windows",
      winSetupBtn: "NotProton",
      winManifestTooltip: "Manifest de Windows",
      hwDetectedTitle: "Hardware Mac detectado",
      cxDetected: "✓ CrossOver detectado",
      cxMissing: "CrossOver no instalado",
      cxTrialBtn: "CrossOver (Prueba 14d)",
      npActive: "✓ NotProton activo",
      npInstalled: "NotProton instalado",
      npInstalledSetup: "NotProton instalado (config.)",
      npNotInstalled: "NotProton no instalado",
      npReadyInstall: "NotProton listo para instalar",
      npLicenseNotice: "NotProton es una aplicación complementaria externa de código abierto con licencia GPLv3 + Valve Steamworks SDK License (no incluida en el código MIT de MacLua). MacLua la descarga de las versiones oficiales y configura Steam automáticamente.",
      npConfigErr: "Error al configurar NotProton.",
      npInstallErr: "Error al descargar o instalar NotProton.",
      npAlreadyInstalled: "NotProton.app ya está instalado en este Mac.",
      npInstalledOk: "NotProton.app instalado en ~/Applications. Completa la configuración del runner de CrossOver en NotProton y reinicia Steam.",
      npCfgDeployed: "CompatToolMapping configurado en '{tool}' ({flavor}) para la app {appid}. Reinicia Steam para descargar y jugar la versión de Windows con NotProton.",
      npCfgNeedsApp: "CompatToolMapping configurado en '{tool}' para la app {appid}. Abre NotProton para terminar de parchear tu runner de CrossOver y reinicia Steam.",
      npCfgPrepared: "CompatToolMapping preparado para '{tool}' (app {appid}). Instala NotProton (GPLv3) con CrossOver 26.3 / Preview para activar Steam Play en macOS.",
      freeAltsDetected: "Alternativas gratuitas detectadas: {alts}",
      freeAltsHint: "Alternativas gratuitas: Kegworks/Sikarugir, Whisky, Heroic, Mythic (y Kaon/Neutron citados en NotProton)",
      hwReasonIntel: "Mac Intel ({chip}) detectado: NotProton está diseñado para Apple Silicon. Usa CrossOver directamente o una alternativa gratuita (Kegworks / Wine).",
      hwReasonUnsupportedOs: "macOS {os} detectado: NotProton requiere macOS 15+ (Sequoia) para Rosetta o macOS 26+ (Tahoe) para FEX.",
      hwReasonFexInstalled: "{chip} (macOS {os}) soporta FEX nativo ARM64: seleccionado '{display}' para máximo rendimiento.",
      hwReasonRosettaInstalled: "{chip} (macOS {os}): seleccionado '{display}' (NotProton recomienda Rosetta para la mejor compatibilidad).",
      hwReasonToolInstalled: "{chip} (macOS {os}): seleccionada herramienta NotProton instalada '{display}'.",
      hwReasonFexAndRosetta: "{chip} ({ram} GB RAM, macOS {os}) soporta Rosetta y FEX: modo recomendado '{flavor}'.",
      hwReasonRosettaOnly: "{chip} ({ram} GB RAM, macOS {os}): el modo óptimo es Rosetta (FEX requiere macOS 26+).",
      altName_kegworks: "Kegworks / Sikarugir",
      altDesc_kegworks: "Alternativa 100 % gratuita y open-source basada en Wine + Apple GPTK/D3DMetal (sin CrossOver).",
      altName_whisky: "Whisky",
      altDesc_whisky: "Wrapper gratuito open-source con interfaz nativa de macOS y Apple Game Porting Toolkit.",
      altName_heroic: "Heroic Games Launcher",
      altDesc_heroic: "Launcher gratuito open-source con soporte integrado de Wine/GPTK para juegos de Windows.",
      altName_mythic: "Mythic",
      altDesc_mythic: "Launcher gratuito open-source para macOS basado en Apple Game Porting Toolkit.",
      altName_wine: "Wine (Homebrew)",
      altDesc_wine: "Entorno gratuito de Wine desde terminal (`brew install --cask wine-stable`).",
      altName_kaon: "Kaon (citado en NotProton)",
      altDesc_kaon: "Proyecto open-source citado en el README de NotProton con objetivos similares para Steam Play en macOS.",
      altName_neutron: "Neutron (citado en NotProton)",
      altDesc_neutron: "Proyecto open-source alternativo citado en el README de NotProton para ejecutar juegos Windows de Steam en macOS.",
      bridgeTimeout: "Tiempo agotado: imposible comunicarse con el bridge de MacLua.",
      bridgeOffline: "Bridge de MacLua desconectado.",
    },
    fr: {
      title: "MacLua Paramètres",
      language: "Langue",
      sources: "Sources de Manifest et Sélection Intelligente",
      srcAuto: "Auto Smart (Dernière version : Sushi + Ryuu + Hubcap + Morrenus)",
      srcSushi: "Sushi (GitHub Raw - Gratuit / Surtout Windows)",
      srcRyuu: "Ryuu (DB Publique - Gratuit)",
      srcHubcap: "Hubcap (hubcapmanifest.com - Clé Hubcap)",
      srcMorrenus: "Morrenus (manifest.morrenus.xyz - Clé Morrenus)",
      hubcapKey: "Clé API Hubcap",
      morrenusKey: "Clé API Morrenus",
      hubcapKeyPlaceholder: "smm_... (Hubcap)",
      morrenusKeyPlaceholder: "clé... (Morrenus)",
      morrenusUrl: "URL du serveur Morrenus (optionnel)",
      winCompatSection: "Jeux Windows & NotProton (macOS)",
      preferFex: "Préférer FEX à Rosetta (Apple Silicon macOS 26+)",
      preferFexSub: "Rosetta est recommandé par défaut par NotProton ; activez FEX pour la traduction native ARM64.",
      installNotProton: "Installer NotProton (GPLv3)",
      installingNotProton: "Installation de NotProton...",
      openNotProton: "Ouvrir NotProton",
      notprotonLoading: "Détection du matériel Mac et de CrossOver...",
      maintenance: "Maintenance",
      repairBtn: "🧹 Réparer la bibliothèque Steam",
      restartBtn: "↻ Redémarrer Steam",
      managedGames: "Jeux gérés dans la bibliothèque",
      loadingGames: "Chargement des jeux...",
      noGames: "Aucun jeu géré trouvé.",
      installed: "Installé",
      remove: "Supprimer",
      close: "Fermer",
      save: "Enregistrer les paramètres",
      saving: "Enregistrement...",
      saved: "✓ Paramètres enregistrés avec succès !",
      saveError: "Erreur lors de l'enregistrement des paramètres.",
      cleaning: "Réparation de la bibliothèque Steam...",
      cleaned: "✓ Bibliothèque Steam réparée avec succès !",
      restarting: "Redémarrage de Steam...",
      removedGame: "{name} retiré de MacLua.",
      removeError: "Erreur lors de la suppression du jeu.",
      addBtn: "Ajouter avec MacLua",
      adding: "Ajout en cours...",
      addedBtn: "✓ Ajouté avec MacLua",
      playBtn: "▶ Jouer avec MacLua",
      removeBtnHeader: "✕ Supprimer de MacLua",
      removing: "Suppression...",
      addedToast: "Jeu ajouté avec succès{src} ! Redémarrez Steam pour le voir dans la bibliothèque.",
      alreadyAddedToast: "Jeu déjà ajouté à MacLua. Vous pouvez l'installer depuis la bibliothèque Steam !",
      restartHeaderBtn: "↻ Redémarrer Steam",
      updateGame: "Mettre à jour",
      updatingGame: "Mise à jour...",
      updatedToast: "✓ Mise à jour in-place démarrée pour {name} !",
      updateDone: "✓ {name} mis à jour vers la dernière version disponible !",
      updatePending: "Mise à jour pas encore disponible sur les sources publiques : MacLua réessaiera automatiquement.",
      updateErrorT: "Échec de la mise à jour.",
      updatePendingBadge: "mise à jour en attente",
      updatingBadge: "mise à jour...",
      upToDate: "à jour",
      missingMacKeyBadge: "clé macOS manquante",
      missingMacKeyToast: "⚠ Manifest Windows chargé (dépôt macOS {depots} manquant). Configurez NotProton ou ajoutez une clé API Hubcap/Morrenus.",
      winModalTitle: "Avertissement : Manifest Windows détecté",
      winModalDesc: "Vous installez un manifest Windows pour {name} (source : {source}). Les jeux Windows nécessitent une couche de compatibilité sous macOS.",
      winModalNativeTip: "Ce jeu possède aussi une version macOS native, mais la source utilisée ne contenait que des dépôts Windows. Vous pouvez ajouter une clé API Hubcap ou Morrenus dans les Paramètres pour les dépôts macOS, ou lancer la version Windows ci-dessous.",
      winModalAutoBtn: "⚡ Configurer NotProton automatiquement",
      winModalConfiguring: "Configuration de NotProton...",
      winModalConfiguredOk: "✓ NotProton configuré ({tool}) ! Redémarrez Steam pour télécharger et jouer à la version Windows.",
      winModalNoCrossoverTitle: "CrossOver non détecté sur ce Mac",
      winModalNoCrossoverDesc: "NotProton nécessite CrossOver 26.3 ou CrossOver Preview (essai gratuit de 14 jours). Sans CrossOver, vous pouvez utiliser l'une de ces alternatives gratuites et open-source pour macOS (y compris les projets cités dans le dépôt NotProton) :",
      winModalOpenLink: "Ouvrir",
      winModalOpenSettings: "Clés API / Paramètres",
      winModalContinue: "Conserver le Manifest Windows",
      winBadge: "Windows",
      winSetupBtn: "NotProton",
      winManifestTooltip: "Manifest Windows",
      hwDetectedTitle: "Matériel Mac détecté",
      cxDetected: "✓ CrossOver détecté",
      cxMissing: "CrossOver absent",
      cxTrialBtn: "CrossOver (Essai 14j)",
      npActive: "✓ NotProton actif",
      npInstalled: "NotProton installé",
      npInstalledSetup: "NotProton installé (config.)",
      npNotInstalled: "NotProton non installé",
      npReadyInstall: "NotProton prêt à installer",
      npLicenseNotice: "NotProton est une application compagnon externe open-source sous licence GPLv3 + Valve Steamworks SDK License (non incluse dans le code MIT de MacLua). MacLua la télécharge depuis les versions officielles et configure Steam automatiquement.",
      npConfigErr: "Échec de la configuration de NotProton.",
      npInstallErr: "Échec du téléchargement ou de l'installation de NotProton.",
      npAlreadyInstalled: "NotProton.app est déjà installé sur ce Mac.",
      npInstalledOk: "NotProton.app installé dans ~/Applications. Terminez la configuration du runner CrossOver dans NotProton puis redémarrez Steam.",
      npCfgDeployed: "CompatToolMapping défini sur '{tool}' ({flavor}) pour l'app {appid}. Redémarrez Steam pour télécharger et lancer la version Windows avec NotProton.",
      npCfgNeedsApp: "CompatToolMapping défini sur '{tool}' pour l'app {appid}. Ouvrez NotProton pour terminer le patch du runner CrossOver, puis redémarrez Steam.",
      npCfgPrepared: "CompatToolMapping préparé pour '{tool}' (app {appid}). Installez NotProton (GPLv3) avec CrossOver 26.3 / Preview pour activer Steam Play sur macOS.",
      freeAltsDetected: "Alternatives gratuites détectées : {alts}",
      freeAltsHint: "Alternatives gratuites : Kegworks/Sikarugir, Whisky, Heroic, Mythic (et Kaon/Neutron cités dans NotProton)",
      hwReasonIntel: "Mac Intel ({chip}) détecté : NotProton est conçu pour Apple Silicon. Utilisez CrossOver directement ou une alternative gratuite (Kegworks / Wine).",
      hwReasonUnsupportedOs: "macOS {os} détecté : NotProton nécessite macOS 15+ (Sequoia) pour Rosetta ou macOS 26+ (Tahoe) pour FEX.",
      hwReasonFexInstalled: "{chip} (macOS {os}) prend en charge FEX ARM64 natif : '{display}' sélectionné pour des performances maximales.",
      hwReasonRosettaInstalled: "{chip} (macOS {os}) : '{display}' sélectionné (Rosetta est recommandé par NotProton pour la meilleure compatibilité).",
      hwReasonToolInstalled: "{chip} (macOS {os}) : outil NotProton installé '{display}' sélectionné.",
      hwReasonFexAndRosetta: "{chip} ({ram} Go RAM, macOS {os}) prend en charge Rosetta et FEX : mode recommandé '{flavor}'.",
      hwReasonRosettaOnly: "{chip} ({ram} Go RAM, macOS {os}) : le mode optimal est Rosetta (FEX nécessite macOS 26+).",
      altName_kegworks: "Kegworks / Sikarugir",
      altDesc_kegworks: "Alternative 100 % gratuite et open-source basée sur Wine + Apple GPTK/D3DMetal (sans CrossOver).",
      altName_whisky: "Whisky",
      altDesc_whisky: "Wrapper gratuit open-source avec interface macOS native et Apple Game Porting Toolkit.",
      altName_heroic: "Heroic Games Launcher",
      altDesc_heroic: "Lanceur gratuit open-source avec support Wine/GPTK intégré pour les jeux Windows.",
      altName_mythic: "Mythic",
      altDesc_mythic: "Lanceur macOS gratuit open-source propulsé par Apple Game Porting Toolkit.",
      altName_wine: "Wine (Homebrew)",
      altDesc_wine: "Runtime Wine gratuit via terminal (`brew install --cask wine-stable`).",
      altName_kaon: "Kaon (cité dans NotProton)",
      altDesc_kaon: "Projet open-source cité dans le README de NotProton avec des objectifs similaires pour Steam Play sur macOS.",
      altName_neutron: "Neutron (cité dans NotProton)",
      altDesc_neutron: "Projet open-source alternatif cité dans le README de NotProton pour exécuter des jeux Windows Steam sur macOS.",
      bridgeTimeout: "Délai dépassé : impossible de communiquer avec le pont MacLua.",
      bridgeOffline: "Pont MacLua hors ligne.",
    },
  };

  function formatRecommendedReason(np) {
    if (!np || !np.hardware) return "";
    const hw = np.hardware;
    const chip = hw.chip || "Mac";
    const os = hw.macos_version || "?";
    const ram = hw.ram_gb || "?";
    if (!hw.is_apple_silicon) {
      return t("hwReasonIntel", { chip });
    }
    const tools = Array.isArray(np.registered_tools) ? np.registered_tools : [];
    const matched = tools.find((x) => x && x.name === np.recommended_tool);
    if (matched) {
      if (matched.flavor === "fex") {
        return t("hwReasonFexInstalled", { chip, os, display: matched.display || matched.name });
      }
      if (matched.flavor === "rosetta") {
        return t("hwReasonRosettaInstalled", { chip, os, display: matched.display || matched.name });
      }
      return t("hwReasonToolInstalled", { chip, os, display: matched.display || matched.name });
    }
    if (!hw.supports_rosetta) {
      return t("hwReasonUnsupportedOs", { os });
    }
    const flavor = np.recommended_flavor || "rosetta";
    if (hw.supports_fex) {
      return t("hwReasonFexAndRosetta", { chip, ram: String(ram), os, flavor });
    }
    return t("hwReasonRosettaOnly", { chip, ram: String(ram), os });
  }

  function formatAltName(alt) {
    if (!alt) return "";
    const key = `altName_${alt.id}`;
    const localized = t(key);
    return localized !== key ? localized : (alt.name || alt.id);
  }

  function formatAltDesc(alt) {
    if (!alt) return "";
    const key = `altDesc_${alt.id}`;
    const localized = t(key);
    return localized !== key ? localized : (alt.description || "");
  }

  function formatCompatConfigMessage(cfg, appid) {
    if (!cfg) return t("npConfigErr");
    const tool = cfg.tool_name || "notproton";
    const flavor = cfg.flavor || "rosetta";
    const aid = String(cfg.appid || appid || "");
    if (cfg.notproton_deployed) {
      return t("npCfgDeployed", { tool, flavor, appid: aid });
    }
    if (cfg.notproton_installed) {
      return t("npCfgNeedsApp", { tool, flavor, appid: aid });
    }
    return t("npCfgPrepared", { tool, flavor, appid: aid });
  }

  function getLang() {
    try {
      return localStorage.getItem("maclua_lang") || "en";
    } catch (e) {
      return "en";
    }
  }

  function setLang(lang) {
    try {
      localStorage.setItem("maclua_lang", lang);
    } catch (e) {}
  }

  function t(key, vars = {}) {
    const lang = getLang();
    const dict = I18N[lang] || I18N.en;
    let str = dict[key] || I18N.en[key] || key;
    for (const [k, v] of Object.entries(vars)) {
      str = str.replace(new RegExp(`\\{${k}\\}`, "g"), v);
    }
    return str;
  }

  // 3a. Pop-up Avviso Manifest Windows + Configurazione Automatica NotProton / Alternative Gratuite
  async function openWindowsManifestModal(addRes, appid) {
    let existing = document.getElementById("maclua-win-overlay");
    if (existing) existing.remove();

    let np = addRes && addRes.notproton ? addRes.notproton : null;
    if (!np) {
      const stRes = await api("/notproton/status");
      np = stRes && stRes.status ? stRes.status : null;
    }

    const overlay = document.createElement("div");
    overlay.id = "maclua-win-overlay";
    overlay.className = "maclua-modal-overlay";

    const gameName = (addRes && addRes.name) || `App ${appid}`;
    const srcName = (addRes && (addRes.winning_source || addRes.source)) || "Windows";
    const missingMac = Array.isArray(addRes && addRes.missing_macos_keys)
      ? addRes.missing_macos_keys
      : [];
    const hasNativeToo = !(addRes && addRes.is_windows_only_game) && missingMac.length > 0;

    const hw = (np && np.hardware) || {};
    const cx = (np && np.crossover) || {};
    const hasCrossOver = Boolean(cx.installed);
    const alts = (np && Array.isArray(np.free_alternatives)) ? np.free_alternatives : [];

    const hwSummary = hw.chip
      ? `${escapeHtml(hw.chip)} (${escapeHtml(hw.arch || "")}) · ${hw.ram_gb || "?"} GB RAM · macOS ${escapeHtml(hw.macos_version || "?")}`
      : "macOS";

    const flavorBadge = np && np.recommended_flavor && np.recommended_flavor !== "none"
      ? `<span class="maclua-pill info">${escapeHtml(np.recommended_flavor.toUpperCase())}</span>`
      : "";

    let runtimeHtml = "";
    if (hasCrossOver) {
      const cxLabel = cx.version
        ? `CrossOver ${cx.version}${cx.is_preview ? " Preview" : ""}${cx.is_fex_build ? " (ARM64/FEX)" : ""}`
        : "CrossOver";
      const npBadge = np && np.notproton_deployed
        ? `<span class="maclua-pill ok">${escapeHtml(t("npActive"))}</span>`
        : np && np.notproton_installed
          ? `<span class="maclua-pill warn">${escapeHtml(t("npInstalledSetup"))}</span>`
          : `<span class="maclua-pill info">${escapeHtml(t("npReadyInstall"))}</span>`;

      runtimeHtml = `
        <div class="maclua-np-card">
          <div class="maclua-np-row">
            <strong>${escapeHtml(cxLabel)}</strong>
            <div style="display:flex;gap:6px;flex-wrap:wrap;">
              <span class="maclua-pill ok">${escapeHtml(t("cxDetected"))}</span>
              ${npBadge}
              ${flavorBadge}
            </div>
          </div>
          <div style="color:#cbd5e1;line-height:1.45;">
            ${escapeHtml(formatRecommendedReason(np))}
          </div>
          <div id="maclua-win-action-status" style="font-size:11.5px;color:#38bdf8;display:none;"></div>
          <div class="maclua-actions-row" style="flex-wrap:wrap;">
            <button id="maclua-win-auto-np" class="maclua-btn maclua-btn-warn">${escapeHtml(t("winModalAutoBtn"))}</button>
            <button id="maclua-win-open-np" class="maclua-btn maclua-btn-secondary">${escapeHtml(t("openNotProton"))}</button>
          </div>
        </div>
      `;
    } else {
      const altRows = alts.map((a) => {
        const badge = a.installed
          ? `<span class="maclua-pill ok">✓ ${escapeHtml(t("installed"))}</span>`
          : "";
        return `
          <div class="maclua-alt-item ${a.installed ? "installed" : ""}">
            <div style="min-width:0;">
              <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
                <strong style="color:#f8fafc;font-size:12px;">${escapeHtml(formatAltName(a))}</strong>
                ${badge}
              </div>
              <div style="color:#94a3b8;font-size:11px;margin-top:2px;">${escapeHtml(formatAltDesc(a))}</div>
            </div>
            <button class="maclua-btn maclua-btn-secondary maclua-alt-open-btn" data-target="${escapeHtml(a.id)}" style="padding:4px 10px;font-size:11px;flex-shrink:0;">
              ${escapeHtml(t("winModalOpenLink"))}
            </button>
          </div>
        `;
      }).join("");

      runtimeHtml = `
        <div class="maclua-np-card" style="border-color:rgba(245,158,11,0.4);">
          <div class="maclua-np-row">
            <strong style="color:#fbbf24;">${escapeHtml(t("winModalNoCrossoverTitle"))}</strong>
            <span class="maclua-pill warn">${escapeHtml(t("cxMissing"))}</span>
          </div>
          <div style="color:#cbd5e1;line-height:1.45;">
            ${escapeHtml(t("winModalNoCrossoverDesc"))}
          </div>
          <div class="maclua-alt-list">${altRows}</div>
          <div id="maclua-win-action-status" style="font-size:11.5px;color:#38bdf8;display:none;"></div>
          <div class="maclua-actions-row" style="flex-wrap:wrap;">
            <button id="maclua-win-install-np-anyway" class="maclua-btn maclua-btn-secondary">${escapeHtml(t("installNotProton"))}</button>
            <button id="maclua-win-open-cx" class="maclua-btn maclua-btn-secondary">${escapeHtml(t("cxTrialBtn"))}</button>
          </div>
        </div>
      `;
    }

    const nativeTipHtml = hasNativeToo
      ? `<div style="font-size:11.5px;color:#93c5fd;background:rgba(56,189,248,0.1);border:1px solid rgba(56,189,248,0.3);border-radius:6px;padding:8px 10px;line-height:1.45;">
           💡 ${escapeHtml(t("winModalNativeTip"))}
         </div>`
      : "";

    overlay.innerHTML = `
      <div class="maclua-modal-content maclua-win-modal">
        <div class="maclua-modal-header">
          <div class="maclua-modal-title" style="color:#fbbf24;">
            <span style="font-size:18px;">⚠</span>
            <span>${escapeHtml(t("winModalTitle"))}</span>
          </div>
          <button class="maclua-modal-close" id="maclua-win-close">✕</button>
        </div>

        <div class="maclua-modal-body">
          <div class="maclua-win-banner">
            ${escapeHtml(t("winModalDesc", { name: gameName, source: srcName }))}
          </div>

          ${nativeTipHtml}

          <div class="maclua-win-hw">
            <div class="maclua-np-row">
              <strong>${escapeHtml(t("hwDetectedTitle"))}</strong>
              ${flavorBadge}
            </div>
            <div>${hwSummary}</div>
          </div>

          ${runtimeHtml}

          <div class="maclua-license-note">
            ${escapeHtml(t("npLicenseNotice"))}
          </div>
        </div>

        <div class="maclua-modal-footer">
          <button id="maclua-win-settings" class="maclua-btn maclua-btn-secondary">${escapeHtml(t("winModalOpenSettings"))}</button>
          <button id="maclua-win-ok" class="maclua-btn maclua-btn-primary">${escapeHtml(t("winModalContinue"))}</button>
        </div>
      </div>
    `;

    document.body.appendChild(overlay);

    const close = () => {
      if (overlay) overlay.remove();
    };
    overlay.querySelector("#maclua-win-close").onclick = close;
    overlay.querySelector("#maclua-win-ok").onclick = close;
    overlay.onclick = (e) => {
      if (e.target === overlay) close();
    };
    overlay.querySelector("#maclua-win-settings").onclick = () => {
      close();
      openSettingsModal();
    };

    const statusEl = overlay.querySelector("#maclua-win-action-status");
    const autoBtn = overlay.querySelector("#maclua-win-auto-np");
    if (autoBtn) {
      autoBtn.onclick = async () => {
        autoBtn.disabled = true;
        autoBtn.innerText = t("winModalConfiguring");
        if (statusEl) {
          statusEl.style.display = "block";
          statusEl.innerText = t("winModalConfiguring");
        }
        const cfg = await api("/notproton/configure", "POST", {
          appid,
          install_if_missing: true,
        });
        if (cfg && cfg.ok) {
          const msg = formatCompatConfigMessage(cfg, appid);
          if (statusEl) {
            statusEl.style.color = "#4ade80";
            statusEl.innerText = msg;
          }
          showToast("MacLua + NotProton", msg);
          autoBtn.disabled = false;
          autoBtn.innerText = t("restartBtn");
          autoBtn.onclick = async () => {
            close();
            showToast("MacLua", t("restarting"));
            await api("/restart-steam", "POST");
          };
        } else {
          autoBtn.disabled = false;
          autoBtn.innerText = t("winModalAutoBtn");
          const err = (cfg && cfg.error) || t("npConfigErr");
          if (statusEl) {
            statusEl.style.color = "#f87171";
            statusEl.innerText = err;
          }
          showToast("MacLua", err);
        }
      };
    }

    const openNpBtn = overlay.querySelector("#maclua-win-open-np");
    if (openNpBtn) {
      openNpBtn.onclick = async () => {
        await api("/notproton/open", "POST", { target: "app" });
      };
    }

    const instAnyBtn = overlay.querySelector("#maclua-win-install-np-anyway");
    if (instAnyBtn) {
      instAnyBtn.onclick = async () => {
        instAnyBtn.disabled = true;
        instAnyBtn.innerText = t("installingNotProton");
        const rep = await api("/notproton/install", "POST", {});
        instAnyBtn.disabled = false;
        instAnyBtn.innerText = t("openNotProton");
        if (rep && rep.ok) {
          const okMsg = rep.already_installed ? t("npAlreadyInstalled") : t("npInstalledOk");
          if (statusEl) {
            statusEl.style.display = "block";
            statusEl.style.color = "#4ade80";
            statusEl.innerText = okMsg;
          }
          showToast("NotProton", okMsg);
        } else {
          const err = (rep && rep.error) || t("npInstallErr");
          if (statusEl) {
            statusEl.style.display = "block";
            statusEl.style.color = "#f87171";
            statusEl.innerText = err;
          }
          showToast("NotProton", err);
        }
      };
    }

    const openCxBtn = overlay.querySelector("#maclua-win-open-cx");
    if (openCxBtn) {
      openCxBtn.onclick = async () => {
        await api("/notproton/open", "POST", { target: "crossover" });
      };
    }

    overlay.querySelectorAll(".maclua-alt-open-btn").forEach((b) => {
      b.onclick = async () => {
        const tgt = b.getAttribute("data-target");
        if (tgt) {
          await api("/notproton/open", "POST", { target: tgt });
        }
      };
    });
  }

  // 3. Modal Impostazioni Semplice & Completo
  async function openSettingsModal() {
    let overlay = document.getElementById("maclua-settings-overlay");
    if (overlay) {
      overlay.remove();
    }

    overlay = document.createElement("div");
    overlay.id = "maclua-settings-overlay";
    overlay.className = "maclua-modal-overlay";

    const curLang = getLang();

    overlay.innerHTML = `
      <div class="maclua-modal-content">
        <div class="maclua-modal-header">
          <div class="maclua-modal-title">
            <img src="${MACLUA_ICON_B64}" class="maclua-title-logo" alt="Logo" />
            <span>${escapeHtml(t("title"))}</span>
          </div>
          <button class="maclua-modal-close" id="maclua-modal-close">✕</button>
        </div>

        <div class="maclua-modal-body">
          <!-- Scelta Lingua / Language Selection -->
          <div class="maclua-setting-group">
            <label class="maclua-setting-label">${escapeHtml(t("language"))}</label>
            <select id="maclua-cfg-lang" class="maclua-select">
              <option value="en" ${curLang === "en" ? "selected" : ""}>English</option>
              <option value="it" ${curLang === "it" ? "selected" : ""}>Italiano</option>
              <option value="de" ${curLang === "de" ? "selected" : ""}>Deutsch</option>
              <option value="es" ${curLang === "es" ? "selected" : ""}>Español</option>
              <option value="fr" ${curLang === "fr" ? "selected" : ""}>Français</option>
            </select>
          </div>

          <!-- Scelta Database / Sorgente con selezione intelligente -->
          <div class="maclua-setting-group">
            <label class="maclua-setting-label">${escapeHtml(t("sources"))}</label>
            <select id="maclua-cfg-source" class="maclua-select">
              <option value="auto">${escapeHtml(t("srcAuto"))}</option>
              <option value="sushi">${escapeHtml(t("srcSushi"))}</option>
              <option value="ryuu">${escapeHtml(t("srcRyuu"))}</option>
              <option value="hubcap">${escapeHtml(t("srcHubcap"))}</option>
              <option value="morrenus">${escapeHtml(t("srcMorrenus"))}</option>
            </select>
          </div>

          <!-- Doppia chiave API separata: Hubcap e Morrenus -->
          <div class="maclua-keys-grid">
            <div class="maclua-setting-group">
              <label class="maclua-setting-label">${escapeHtml(t("hubcapKey"))}</label>
              <input type="password" id="maclua-cfg-hubcap-key" class="maclua-input" placeholder="${escapeHtml(t("hubcapKeyPlaceholder"))}" autocomplete="off" />
            </div>
            <div class="maclua-setting-group">
              <label class="maclua-setting-label">${escapeHtml(t("morrenusKey"))}</label>
              <input type="password" id="maclua-cfg-morrenus-key" class="maclua-input" placeholder="${escapeHtml(t("morrenusKeyPlaceholder"))}" autocomplete="off" />
            </div>
          </div>

          <div class="maclua-setting-group">
            <label class="maclua-setting-label" style="font-size:11.5px;color:#94a3b8;">${escapeHtml(t("morrenusUrl"))}</label>
            <input type="text" id="maclua-cfg-morrenus-url" class="maclua-input" placeholder="https://manifest.morrenus.xyz" autocomplete="off" />
          </div>

          <!-- Giochi Windows & NotProton -->
          <div class="maclua-setting-group">
            <label class="maclua-setting-label">${escapeHtml(t("winCompatSection"))}</label>
            <div id="maclua-np-card" class="maclua-np-card">
              <div style="color:#94a3b8;">${escapeHtml(t("notprotonLoading"))}</div>
            </div>
            <label class="maclua-toggle-item" style="margin-top:4px;">
              <input type="checkbox" id="maclua-cfg-prefer-fex" />
              <span class="maclua-toggle-text">
                <strong>${escapeHtml(t("preferFex"))}</strong>
                <small>${escapeHtml(t("preferFexSub"))}</small>
              </span>
            </label>
          </div>

          <!-- Azioni di Manutenzione -->
          <div class="maclua-setting-group">
            <label class="maclua-setting-label">${escapeHtml(t("maintenance"))}</label>
            <div class="maclua-actions-row">
              <button id="maclua-act-cleanup" class="maclua-btn maclua-btn-secondary">
                ${escapeHtml(t("repairBtn"))}
              </button>
              <button id="maclua-act-restart" class="maclua-btn maclua-btn-secondary">
                ${escapeHtml(t("restartBtn"))}
              </button>
            </div>
          </div>

          <!-- Libreria Gestita -->
          <div class="maclua-setting-group">
            <label class="maclua-setting-label">${escapeHtml(t("managedGames"))}</label>
            <div id="maclua-managed-list" class="maclua-managed-list">
              <div style="color: #94a3b8; padding: 6px; font-size: 12px;">${escapeHtml(t("loadingGames"))}</div>
            </div>
          </div>
        </div>

        <div class="maclua-modal-footer">
          <button id="maclua-btn-cancel" class="maclua-btn maclua-btn-cancel">${escapeHtml(t("close"))}</button>
          <button id="maclua-btn-save" class="maclua-btn maclua-btn-primary">${escapeHtml(t("save"))}</button>
        </div>
      </div>
    `;

    document.body.appendChild(overlay);

    const close = () => {
      if (overlay) overlay.remove();
    };

    overlay.querySelector("#maclua-modal-close").onclick = close;
    overlay.querySelector("#maclua-btn-cancel").onclick = close;
    overlay.onclick = (e) => {
      if (e.target === overlay) close();
    };

    const srcSel = overlay.querySelector("#maclua-cfg-source");
    const hubcapInp = overlay.querySelector("#maclua-cfg-hubcap-key");
    const morrenusInp = overlay.querySelector("#maclua-cfg-morrenus-key");
    const morrenusUrlInp = overlay.querySelector("#maclua-cfg-morrenus-url");
    const preferFexChk = overlay.querySelector("#maclua-cfg-prefer-fex");
    const langSel = overlay.querySelector("#maclua-cfg-lang");

    langSel.onchange = () => {
      const selected = langSel.value;
      setLang(selected);
      const prevSource = srcSel.value;
      const prevHc = hubcapInp.value;
      const prevMr = morrenusInp.value;
      const prevMrUrl = morrenusUrlInp.value;
      const prevFex = preferFexChk.checked;
      openSettingsModal().then(() => {
        const newOverlay = document.getElementById("maclua-settings-overlay");
        if (newOverlay) {
          const newSrc = newOverlay.querySelector("#maclua-cfg-source");
          const newHc = newOverlay.querySelector("#maclua-cfg-hubcap-key");
          const newMr = newOverlay.querySelector("#maclua-cfg-morrenus-key");
          const newMrUrl = newOverlay.querySelector("#maclua-cfg-morrenus-url");
          const newFex = newOverlay.querySelector("#maclua-cfg-prefer-fex");
          if (newSrc && prevSource) newSrc.value = prevSource;
          if (newHc) newHc.value = prevHc;
          if (newMr) newMr.value = prevMr;
          if (newMrUrl) newMrUrl.value = prevMrUrl;
          if (newFex) newFex.checked = prevFex;
        }
      });
    };

    function renderNotProtonCard(np) {
      const card = overlay.querySelector("#maclua-np-card");
      if (!card || !np) return;
      const hw = np.hardware || {};
      const cx = np.crossover || {};
      if (preferFexChk && !hw.supports_fex) {
        preferFexChk.disabled = true;
      }
      const cxPill = cx.installed
        ? `<span class="maclua-pill ok">✓ CrossOver ${escapeHtml(cx.version || "")}</span>`
        : `<span class="maclua-pill warn">${escapeHtml(t("cxMissing"))}</span>`;
      const npPill = np.notproton_deployed
        ? `<span class="maclua-pill ok">${escapeHtml(t("npActive"))}</span>`
        : np.notproton_installed
          ? `<span class="maclua-pill warn">${escapeHtml(t("npInstalled"))}</span>`
          : `<span class="maclua-pill info">${escapeHtml(t("npNotInstalled"))}</span>`;
      const altsDetected = Array.isArray(np.detected_free_alternatives) && np.detected_free_alternatives.length > 0
        ? `<div style="color:#4ade80;font-size:11px;">${escapeHtml(t("freeAltsDetected", { alts: np.detected_free_alternatives.join(", ") }))}</div>`
        : !cx.installed
          ? `<div style="color:#94a3b8;font-size:11px;">${escapeHtml(t("freeAltsHint"))}</div>`
          : "";

      const actionLabel = np.notproton_installed ? t("openNotProton") : t("installNotProton");
      card.innerHTML = `
        <div class="maclua-np-row">
          <span style="color:#e2e8f0;font-weight:600;">${escapeHtml(hw.chip || "Mac")} · macOS ${escapeHtml(hw.macos_version || "?")}</span>
          <div style="display:flex;gap:5px;flex-wrap:wrap;">${cxPill}${npPill}</div>
        </div>
        <div style="color:#cbd5e1;font-size:11.5px;line-height:1.4;">${escapeHtml(formatRecommendedReason(np))}</div>
        ${altsDetected}
        <div class="maclua-actions-row" style="flex-wrap:wrap;">
          <button id="maclua-np-action-btn" class="maclua-btn maclua-btn-secondary" style="padding:5px 10px;font-size:11px;">${escapeHtml(actionLabel)}</button>
          <button id="maclua-np-repo-btn" class="maclua-btn maclua-btn-cancel" style="padding:5px 10px;font-size:11px;">GitHub NotProton (GPLv3)</button>
        </div>
      `;

      const actBtn = card.querySelector("#maclua-np-action-btn");
      if (actBtn) {
        actBtn.onclick = async (ev) => {
          ev.preventDefault();
          if (np.notproton_installed) {
            await api("/notproton/open", "POST", { target: "app" });
          } else {
            actBtn.disabled = true;
            actBtn.innerText = t("installingNotProton");
            const rep = await api("/notproton/install", "POST", {});
            actBtn.disabled = false;
            if (rep && rep.ok) {
              showToast("NotProton", rep.already_installed ? t("npAlreadyInstalled") : t("npInstalledOk"));
              const st = await api("/notproton/status");
              if (st && st.status) renderNotProtonCard(st.status);
            } else {
              actBtn.innerText = t("installNotProton");
              showToast("NotProton", (rep && rep.error) || t("npInstallErr"));
            }
          }
        };
      }
      const repoBtn = card.querySelector("#maclua-np-repo-btn");
      if (repoBtn) {
        repoBtn.onclick = async (ev) => {
          ev.preventDefault();
          await api("/notproton/open", "POST", { target: "notproton" });
        };
      }
    }

    api("/notproton/status").then((res) => {
      if (res && res.status) renderNotProtonCard(res.status);
    });

    function renderGames(games) {
      const listEl = overlay.querySelector("#maclua-managed-list");
      if (!listEl) return;
      if (!games || !games.length) {
        listEl.innerHTML = `<div style="color: #94a3b8; padding: 6px; font-size: 12px;">${escapeHtml(t("noGames"))}</div>`;
        return;
      }
      listEl.innerHTML = "";
      for (const g of games) {
        const item = document.createElement("div");
        item.className = "maclua-game-item";
        const installedBadge = g.installed
          ? `<span style="margin-left: 8px; font-size: 10px; color: #22c55e; font-weight: 700;">[${escapeHtml(t("installed"))}]</span>`
          : "";
        const up = g.update || null;
        let updateStatusBadge = "";
        const hasUpdate = Boolean(
          g.installed && up && (
            up.has_update === true ||
            up.status === "pending" ||
            up.status === "error" ||
            (up.latest_buildid && up.current_buildid && Number(up.latest_buildid) > Number(up.current_buildid))
          )
        );
        if (up && up.status === "pending") {
          const tip = escapeHtml((up && up.message) || t("updatePending"));
          updateStatusBadge = `<span title="${tip}" style="margin-left: 8px; font-size: 10px; color: #f59e0b; font-weight: 700;">[⬆ ${escapeHtml(t("updatePendingBadge"))}]</span>`;
        } else if (up && up.status === "updating") {
          updateStatusBadge = `<span style="margin-left: 8px; font-size: 10px; color: #38bdf8; font-weight: 700;">[⏳ ${escapeHtml(t("updatingBadge"))}]</span>`;
        } else if (up && up.status === "error") {
          const tip = escapeHtml((up && up.message) || t("updateErrorT"));
          updateStatusBadge = `<span title="${tip}" style="margin-left: 8px; font-size: 10px; color: #ef4444; font-weight: 700;">[⚠ ${escapeHtml(t("updateErrorT"))}]</span>`;
        } else if (g.installed && up && up.status === "ok") {
          updateStatusBadge = `<span style="margin-left: 8px; font-size: 10px; color: #38bdf8; font-weight: 600;">[✓ ${escapeHtml(t("upToDate"))}]</span>`;
        }
        const missingMacKeys = Array.isArray(g.missing_macos_keys) ? g.missing_macos_keys : [];
        const isWinGame = Boolean(g.is_windows_manifest);
        const winBadge = isWinGame
          ? `<span title="${escapeHtml(g.compat_tool_mapped ? `NotProton: ${g.compat_tool_mapped}` : t("winManifestTooltip"))}" style="margin-left: 8px; font-size: 10px; color: #fbbf24; font-weight: 700;">[${escapeHtml(t("winBadge"))}${g.compat_tool_mapped ? " ✓" : ""}]</span>`
          : "";
        const macKeyBadge = missingMacKeys.length > 0 && !g.compat_tool_mapped
          ? `<span title="${escapeHtml(t("missingMacKeyToast", { depots: missingMacKeys.join(", ") }))}" style="margin-left: 8px; font-size: 10px; color: #ef4444; font-weight: 700;">[⚠ ${escapeHtml(t("missingMacKeyBadge"))}: ${escapeHtml(missingMacKeys.join(","))}]</span>`
          : "";
        const winBtn = isWinGame
          ? `<button class="maclua-btn-win" data-aid="${g.appid}">⚙ ${escapeHtml(t("winSetupBtn"))}</button>`
          : "";
        const updateBtn = hasUpdate
          ? `<button class="maclua-btn-update" data-aid="${g.appid}">${escapeHtml(t("updateGame"))}</button>`
          : "";
        item.innerHTML = `
          <div style="display: flex; align-items: center; min-width: 0; flex-wrap: wrap;">
            <span class="maclua-game-item-name" title="${escapeHtml(g.name)}">${escapeHtml(g.name)}</span>
            <span class="maclua-game-item-id">(${g.appid})</span>
            ${installedBadge}
            ${winBadge}
            ${macKeyBadge}
            ${updateStatusBadge}
          </div>
          <div class="maclua-game-item-actions">
            ${winBtn}
            ${updateBtn}
            <button class="maclua-btn-remove" data-aid="${g.appid}">${escapeHtml(t("remove"))}</button>
          </div>
        `;
        const wBtn = item.querySelector(".maclua-btn-win");
        if (wBtn) {
          wBtn.onclick = (e) => {
            e.preventDefault();
            close();
            openWindowsManifestModal(g, g.appid);
          };
        }
        const uBtn = item.querySelector(".maclua-btn-update");
        if (uBtn) {
          uBtn.onclick = async (e) => {
            e.preventDefault();
            uBtn.disabled = true;
            uBtn.innerText = t("updatingGame");
            showToast("MacLua", t("updatingGame"));
            const res = await api("/update", "POST", { appid: g.appid });
            if (!res || !res.ok) {
              uBtn.disabled = false;
              uBtn.innerText = t("updateGame");
              showToast("MacLua", (res && res.error) || t("updateErrorT"));
              return;
            }
            const before = JSON.stringify(up || null);
            const started = Date.now();
            const poll = setInterval(async () => {
              const st = await api("/update-status");
              const entry = st && st.status && st.status[String(g.appid)];
              if (!entry || (JSON.stringify(entry) === before && entry.status !== "updating")) {
                if (Date.now() - started > 120000) {
                  clearInterval(poll);
                  showToast("MacLua", t("updatePending"));
                  refreshLibrary();
                }
                return;
              }
              if (entry.status === "ok" && entry.updated_at) {
                clearInterval(poll);
                showToast("MacLua", t("updateDone", { name: g.name }));
                refreshLibrary();
                return;
              }
              if (entry && entry.status === "pending") {
                clearInterval(poll);
                showToast("MacLua", t("updatePending"));
                refreshLibrary();
                return;
              }
              if (entry && entry.status === "error") {
                clearInterval(poll);
                showToast("MacLua", t("updateErrorT") + " " + (entry.message || ""));
                refreshLibrary();
                return;
              }
              if (Date.now() - started > 120000) {
                clearInterval(poll);
                showToast("MacLua", t("updatePending"));
                refreshLibrary();
              }
            }, 3000);
          };
        }
        item.querySelector(".maclua-btn-remove").onclick = async (e) => {
          e.preventDefault();
          const aid = g.appid;
          item.style.opacity = "0.5";
          const rem = await api("/remove", "POST", { appid: aid });
          if (rem && rem.ok) {
            showToast("MacLua", t("removedGame", { name: g.name }));
            refreshLibrary();
          } else {
            item.style.opacity = "1";
            showToast("MacLua", t("removeError"));
          }
        };
        listEl.appendChild(item);
      }
    }

    if (window.__MACLUA && Array.isArray(window.__MACLUA.initialGames) && window.__MACLUA.initialGames.length > 0) {
      renderGames(window.__MACLUA.initialGames);
    }

    async function refreshLibrary() {
      const libRes = await api("/library");
      const games = (libRes && libRes.games) || [];
      if (window.__MACLUA) {
        window.__MACLUA.initialGames = games;
      }
      renderGames(games);
    }
    refreshLibrary();

    api("/settings").then((cfgRes) => {
      const cfg = (cfgRes && (cfgRes.settings || cfgRes)) || {};
      if (cfg.preferred_source && srcSel) srcSel.value = cfg.preferred_source;
      if (typeof cfg.hubcap_key === "string" && hubcapInp) hubcapInp.value = cfg.hubcap_key;
      if (typeof cfg.morrenus_key === "string" && morrenusInp) morrenusInp.value = cfg.morrenus_key;
      if (typeof cfg.morrenus_base_url === "string" && morrenusUrlInp) {
        morrenusUrlInp.value = cfg.morrenus_base_url;
      }
      if (preferFexChk && typeof cfg.notproton_prefer_fex === "boolean") {
        preferFexChk.checked = cfg.notproton_prefer_fex;
      }
    });

    overlay.querySelector("#maclua-act-cleanup").onclick = async (e) => {
      e.preventDefault();
      const btn = e.target;
      btn.disabled = true;
      btn.innerText = t("cleaning");
      const res = await api("/cleanup-manifests", "POST");
      btn.disabled = false;
      btn.innerText = t("repairBtn");
      if (res && res.ok) {
        showToast("MacLua", t("cleaned"));
        refreshLibrary();
      } else {
        showToast("MacLua", t("cleaned"));
      }
    };

    overlay.querySelector("#maclua-act-restart").onclick = async (e) => {
      e.preventDefault();
      const btn = e.target;
      btn.disabled = true;
      btn.innerText = t("restarting");
      showToast("MacLua", t("restarting"));
      close();
      await api("/restart-steam", "POST");
    };

    overlay.querySelector("#maclua-btn-save").onclick = async (e) => {
      e.preventDefault();
      const saveBtn = e.target;
      saveBtn.disabled = true;
      saveBtn.innerText = t("saving");
      const payload = {
        language: langSel.value,
        preferred_source: srcSel.value,
        hubcap_key: hubcapInp.value.trim(),
        morrenus_key: morrenusInp.value.trim(),
        morrenus_base_url: morrenusUrlInp.value.trim() || "https://manifest.morrenus.xyz",
        notproton_prefer_fex: Boolean(preferFexChk && preferFexChk.checked),
        auto_update_apps: true,
        donate_keys: false,
      };
      const res = await api("/settings", "POST", payload);
      saveBtn.disabled = false;
      saveBtn.innerText = t("save");
      if (res && res.ok) {
        showToast("MacLua", t("saved"));
        close();
      } else {
        showToast("MacLua", t("saveError"));
      }
    };
  }

  // 4. Iniezione del quadratino con logo accanto al carrello (istantaneo, persistente, simmetrico)
  function ensureCartHeaderButton() {
    const cartAnchor =
      document.querySelector("a[href*='/cart']") ||
      document.getElementById("cart_link") ||
      document.getElementById("cart_status_data") ||
      document.querySelector("div[class*='cart_status']") ||
      document.querySelector("div[class*='Cart']") ||
      document.querySelector("div._1wn1lBlAzl3HMRqS1llwie") ||
      document.querySelector("div[class*='DesktopStoreHeader']") ||
      document.querySelector("div[class*='StoreHeader']") ||
      document.querySelector("div[class*='store_header']") ||
      document.querySelector("a[href*='/wishlist']") ||
      document.getElementById("wishlist_link") ||
      document.getElementById("global_action_menu");

    if (!cartAnchor) {
      return;
    }

    const parent = cartAnchor.tagName === "DIV" ? cartAnchor : cartAnchor.parentElement;
    if (!parent) {
      return;
    }

    let btn = document.getElementById("maclua-store-header-btn");
    if (!btn) {
      btn = document.createElement("button");
      btn.id = "maclua-store-header-btn";
      btn.className = "maclua-store-header-btn";
      btn.innerHTML = `<img src="${MACLUA_ICON_B64}" alt="MacLua" class="maclua-header-icon" />`;
    }

    btn.title = t("title");
    btn.setAttribute("aria-label", t("title"));
    btn.onclick = (e) => {
      e.preventDefault();
      e.stopPropagation();
      openSettingsModal();
    };

    // Assicura che il pulsante sia sempre connesso fisicamente nel DOM dentro il container del carrello
    if (!btn.isConnected || !parent.contains(btn)) {
      if (cartAnchor.tagName === "DIV") {
        cartAnchor.appendChild(btn);
      } else {
        cartAnchor.insertAdjacentElement("beforebegin", btn);
      }
    }

    // Dimensionamento e allineamento simmetrico con il blocco del carrello (mai 0px anche prima di layout completo)
    const cartStyle = window.getComputedStyle(cartAnchor);
    const measuredHeight = cartAnchor.offsetHeight || parseFloat(cartStyle.height) || 0;
    const h = (measuredHeight >= 20 && measuredHeight <= 50) ? Math.round(measuredHeight) : 32;
    btn.style.height = `${h}px`;
    btn.style.width = `${h}px`;
    btn.style.minWidth = `${h}px`;
    btn.style.minHeight = `${h}px`;
    btn.style.boxSizing = "border-box";
    btn.style.display = "inline-flex";
    btn.style.alignItems = "center";
    btn.style.justifyContent = "center";
    btn.style.alignSelf = "center";
    btn.style.verticalAlign = "middle";
    btn.style.borderRadius = (cartStyle.borderRadius && cartStyle.borderRadius !== "0px") ? cartStyle.borderRadius : "3px";
    btn.style.margin = "0 6px";
    btn.style.padding = "0";
    btn.style.transform = "none";
    btn.style.visibility = "visible";
    btn.style.opacity = "1";
  }

  window.ensureCartHeaderButton = ensureCartHeaderButton;
  window.injectStoreUI = injectStoreUI;

  function injectCartHeaderButton() {
    ensureCartHeaderButton();
  }


  // 5. Pulsante "Riavvia Steam" temporaneo nella pagina gioco
  function ensureRestartButton(headerTarget, anchorBtn) {
    let restartBtn = document.getElementById("maclua-restart-btn");
    if (!restartBtn) {
      restartBtn = document.createElement("button");
      restartBtn.id = "maclua-restart-btn";
      restartBtn.className = "maclua-header-btn restart";
      restartBtn.innerText = t("restartHeaderBtn");
      if (anchorBtn && anchorBtn.parentNode) {
        anchorBtn.insertAdjacentElement("afterend", restartBtn);
      } else if (headerTarget) {
        headerTarget.appendChild(restartBtn);
      }
    }
    restartBtn.onclick = async (e) => {
      e.preventDefault();
      restartBtn.disabled = true;
      restartBtn.innerText = t("restarting");
      showToast("MacLua", t("restarting"));
      window.__MacLuaPendingRestart = null;
      await api("/restart-steam", "POST");
    };
    return restartBtn;
  }

  function removeRestartButton() {
    const restartBtn = document.getElementById("maclua-restart-btn");
    if (restartBtn) restartBtn.remove();
  }

  function ensureRemoveButton(headerTarget, anchorBtn, appid) {
    let removeBtn = document.getElementById("maclua-remove-btn");
    if (!removeBtn) {
      removeBtn = document.createElement("button");
      removeBtn.id = "maclua-remove-btn";
      removeBtn.className = "maclua-header-btn remove";
      removeBtn.innerText = t("removeBtnHeader");
      if (anchorBtn && anchorBtn.parentNode) {
        anchorBtn.insertAdjacentElement("afterend", removeBtn);
      } else if (headerTarget) {
        headerTarget.appendChild(removeBtn);
      }
    }
    removeBtn.onclick = async (e) => {
      e.preventDefault();
      removeBtn.disabled = true;
      removeBtn.innerText = t("removing");
      const res = await api("/remove", "POST", { appid });
      if (res && res.ok) {
        showToast("MacLua", t("removedGame", { name: String(appid) }));
        if (anchorBtn) {
          anchorBtn.className = "maclua-header-btn";
          anchorBtn.innerText = t("addBtn");
          anchorBtn.dataset.status = "unmanaged";
          anchorBtn.onclick = (ev) => {
            ev.preventDefault();
            handleAddOrPlay(appid);
          };
        }
        removeRemoveButton();
        removeRestartButton();
      } else {
        removeBtn.disabled = false;
        removeBtn.innerText = t("removeBtnHeader");
        const err = res ? (res.error || t("removeError")) : t("removeError");
        showToast("MacLua", err);
      }
    };
    return removeBtn;
  }

  function removeRemoveButton() {
    const removeBtn = document.getElementById("maclua-remove-btn");
    if (removeBtn) removeBtn.remove();
  }

  // 6. Gestione click Aggiungi nella pagina gioco
  async function handleAddOrPlay(appid) {
    const btn = document.getElementById("maclua-header-btn");
    if (btn) {
      btn.classList.add("loading");
      btn.innerText = t("adding");
    }

    const res = await api("/add", "POST", { appid });
    if (res && res.ok) {
      const srcName = res.source ? ` (${res.source})` : "";
      const missingMac = Array.isArray(res.missing_macos_keys) ? res.missing_macos_keys : [];
      if (res.is_windows_manifest) {
        openWindowsManifestModal(res, res.appid || appid);
      } else if (missingMac.length > 0) {
        showToast("MacLua ⚠", t("missingMacKeyToast", { depots: missingMac.join(", ") }));
      } else {
        showToast("MacLua", t("addedToast", { src: srcName }));
      }
      window.__MacLuaPendingRestart = String(appid);
      if (btn) {
        btn.classList.remove("loading");
        btn.className = "maclua-header-btn added";
        btn.innerText = t("addedBtn");
        btn.dataset.status = "managed";
        btn.onclick = (e) => {
          e.preventDefault();
          if (res.is_windows_manifest) {
            openWindowsManifestModal(res, res.appid || appid);
          } else {
            showToast("MacLua", t("alreadyAddedToast"));
          }
        };
        const headerTarget = document.querySelector(".apphub_OtherSiteInfo");
        removeRemoveButton();
        ensureRestartButton(headerTarget, btn);
      }
    } else {
      if (btn) {
        btn.classList.remove("loading");
        btn.className = "maclua-header-btn";
        btn.innerText = t("addBtn");
      }
      const err = res ? (res.error || t("removeError")) : t("bridgeOffline");
      showToast("MacLua", err);
    }
  }

  let isInjecting = false;

  // 7. Loop di iniezione Store UI
  async function injectStoreUI() {
    if (isInjecting) return;
    isInjecting = true;

    try {
      // Inietta sempre il pulsante del menu impostazioni accanto al carrello nello store
      injectCartHeaderButton();

      // Comparire accanto a "Hub della Comunità" SOLO nelle pagine gioco (/app/<id>)
      const m = location.pathname.match(/\/app\/(\d+)/);
      const appid = m ? parseInt(m[1], 10) : null;
      if (!appid) {
        const curBtn = document.getElementById("maclua-header-btn");
        if (curBtn) curBtn.remove();
        removeRestartButton();
        removeRemoveButton();
        return;
      }

      const headerTarget = document.querySelector(".apphub_OtherSiteInfo");
      if (!headerTarget) return;

      let headerBtn = document.getElementById("maclua-header-btn");

      if (headerBtn && headerBtn.dataset.appid === String(appid) && headerTarget.contains(headerBtn) && headerBtn.dataset.status) {
        return;
      }

      if (!headerBtn) {
        headerBtn = document.createElement("button");
        headerBtn.id = "maclua-header-btn";
        headerTarget.prepend(headerBtn);
      } else if (!headerTarget.contains(headerBtn)) {
        headerTarget.prepend(headerBtn);
      }

      if (headerBtn.dataset.appid !== String(appid)) {
        headerBtn.dataset.appid = String(appid);
        delete headerBtn.dataset.status;
      }

      const info = await api(`/game/${appid}`);
      const isInstalled = Boolean(info && info.installed);
      const isManaged = Boolean(info && info.managed);

      if (isInstalled) {
        headerBtn.className = "maclua-header-btn installed";
        headerBtn.innerText = t("playBtn");
        headerBtn.dataset.status = "installed";
        headerBtn.onclick = (e) => {
          e.preventDefault();
          location.href = `steam://run/${appid}`;
        };
        removeRestartButton();
        removeRemoveButton();
      } else if (isManaged) {
        headerBtn.className = "maclua-header-btn added";
        headerBtn.innerText = t("addedBtn");
        headerBtn.dataset.status = "managed";
        headerBtn.onclick = (e) => {
          e.preventDefault();
          showToast("MacLua", t("alreadyAddedToast"));
        };
        if (window.__MacLuaPendingRestart === String(appid)) {
          ensureRestartButton(headerTarget, headerBtn);
          removeRemoveButton();
        } else {
          removeRestartButton();
          ensureRemoveButton(headerTarget, headerBtn, appid);
        }
      } else {
        headerBtn.className = "maclua-header-btn";
        headerBtn.innerText = t("addBtn");
        headerBtn.dataset.status = "unmanaged";
        headerBtn.onclick = (e) => {
          e.preventDefault();
          handleAddOrPlay(appid);
        };
        removeRestartButton();
        removeRemoveButton();
      }
    } finally {
      isInjecting = false;
    }
  }

  let throttleTimer = null;
  function triggerInjectThrottled() {
    if (throttleTimer) return;
    throttleTimer = setTimeout(() => {
      throttleTimer = null;
      injectStoreUI();
    }, 200);
  }

  function init() {
    ensureCartHeaderButton();
    injectStoreUI();

    if (window.__MacLuaObserver) {
      window.__MacLuaObserver.disconnect();
    }
    if (window.__MacLuaInterval) {
      clearInterval(window.__MacLuaInterval);
    }
    if (window.__MacLuaFastInterval) {
      clearInterval(window.__MacLuaFastInterval);
    }

    // Ascolta cambi finestra, focus e tab per mostrare istantaneamente il blocchetto
    window.addEventListener("focus", ensureCartHeaderButton);
    window.addEventListener("blur", ensureCartHeaderButton);
    document.addEventListener("visibilitychange", ensureCartHeaderButton);
    window.addEventListener("pageshow", ensureCartHeaderButton);
    window.addEventListener("popstate", () => {
      ensureCartHeaderButton();
      triggerInjectThrottled();
    });

    const observer = new MutationObserver((mutations) => {
      for (const m of mutations) {
        if (m.target && m.target.id && m.target.id.startsWith("maclua-")) return;
      }
      // Verifica e inietta istantaneamente il quadratino a latenza zero
      ensureCartHeaderButton();
      triggerInjectThrottled();
    });

    observer.observe(document.documentElement, {
      childList: true,
      subtree: true,
    });
    window.__MacLuaObserver = observer;

    const origPush = history.pushState;
    if (origPush && !window.__MacLuaPushStatePatched) {
      window.__MacLuaPushStatePatched = true;
      history.pushState = function () {
        origPush.apply(this, arguments);
        ensureCartHeaderButton();
        triggerInjectThrottled();
      };
    }

    // Battito ad alta frequenza (40ms) per i primi 3 secondi mentre React idrata la pagina
    let fastTicks = 0;
    window.__MacLuaFastInterval = setInterval(() => {
      ensureCartHeaderButton();
      fastTicks++;
      if (fastTicks > 75) {
        clearInterval(window.__MacLuaFastInterval);
      }
    }, 40);

    // Controllo periodico regolare
    window.__MacLuaInterval = setInterval(() => {
      ensureCartHeaderButton();
      triggerInjectThrottled();
    }, 400);
  }

  // Esegui init immediatamente (funziona anche a inizio parsing grazie a document.documentElement)
  init();
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", () => {
      ensureCartHeaderButton();
      injectStoreUI();
    });
  }

  window.__MacLuaVersion = 14;
  window.__MacLuaReady = true;
})();
