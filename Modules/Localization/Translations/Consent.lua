---@class QuestieTraceCore
local Core = QuestieTraceCore

---@type l10n
local l10n = Core.l10n

local consentLocales = {
  ["Allow QuestieTrace to record gameplay, including quest progress, positions, loot and a snapshot of your Questie settings if loaded? Data stays on this device unless you export and share it."] = {
    ["enUS"] = true,
    ["deDE"] = "Darf QuestieTrace Spieldaten wie Questfortschritt, Positionen, Beute und bei geladenem Questie deine aktuellen Questie-Einstellungen aufzeichnen? Die Daten bleiben auf diesem Gerät, bis du sie exportierst und teilst.", -- 🤖
    ["esES"] = "¿Permites que QuestieTrace registre el progreso de misiones, posiciones, botín y los ajustes actuales de Questie si está cargado? Los datos se quedan en este dispositivo salvo que los exportes y compartas.", -- 🤖
    ["esMX"] = "¿Permites que QuestieTrace registre el progreso de misiones, posiciones, botín y la configuración actual de Questie si está cargado? Los datos se quedan en este dispositivo a menos que los exportes y compartas.", -- 🤖
    ["frFR"] = "Autoriser QuestieTrace à enregistrer la progression des quêtes, les positions, le butin et les réglages actuels de Questie si celui-ci est chargé ? Les données restent sur cet appareil sauf si vous les exportez et les partagez.", -- 🤖
    ["koKR"] = "QuestieTrace에서 퀘스트 진행 상황, 위치, 전리품과 Questie가 로드된 경우 현재 Questie 설정을 기록하도록 허용할까요? 데이터를 내보내고 공유하지 않는 한 이 기기에만 저장됩니다.", -- 🤖
    ["ptBR"] = "Permitir que o QuestieTrace registre o progresso das missões, posições, saques e as configurações atuais do Questie se ele estiver carregado? Os dados ficam neste dispositivo, a menos que você os exporte e compartilhe.", -- 🤖
    ["ruRU"] = "Разрешить QuestieTrace записывать ход выполнения заданий, координаты, добычу и текущие настройки Questie, если аддон загружен? Данные останутся на этом устройстве, пока вы их не экспортируете и не поделитесь ими.", -- 🤖
    ["zhCN"] = "允许 QuestieTrace 记录任务进度、位置、战利品等游戏数据，并在 Questie 已加载时记录一份当前设置吗？除非你主动导出并分享，否则数据只会保存在此设备上。", -- 🤖
    ["zhTW"] = "允許 QuestieTrace 記錄任務進度、位置、戰利品等遊戲資料，並在 Questie 已載入時記錄一份目前的設定嗎？除非你主動匯出並分享，否則資料只會保存在此裝置上。", -- 🤖
  },
  ["Thank you for helping improve Questie! Your gameplay data is being collected locally on this device."] = {
    ["enUS"] = true,
    ["deDE"] = "Danke, dass du hilfst, Questie zu verbessern! Deine Spieldaten werden lokal auf diesem Gerät gesammelt.", -- 🤖
    ["esES"] = "¡Gracias por ayudar a mejorar Questie! Tus datos de juego se están recopilando localmente.", -- 🤖
    ["esMX"] = "¡Gracias por ayudar a mejorar Questie! Tus datos de juego se están recopilando localmente.", -- 🤖
    ["frFR"] = "Merci de nous aider à améliorer Questie ! Vos données de jeu sont collectées localement.", -- 🤖
    ["koKR"] = "Questie 개선에 도움을 주셔서 감사합니다! 게임 데이터가 이 기기에 로컬로 수집되고 있습니다.", -- 🤖
    ["ptBR"] = "Obrigado por ajudar a melhorar o Questie! Seus dados de jogo estão sendo coletados localmente.", -- 🤖
    ["ruRU"] = "Спасибо, что помогаете улучшить Questie! Ваши игровые данные собираются локально на этом устройстве.", -- 🤖
    ["zhCN"] = "感谢您帮助改进 Questie！您的游戏数据正在此设备上本地收集。", -- 🤖
    ["zhTW"] = "感謝您協助改善 Questie！您的遊戲資料正在此裝置上進行本機收集。", -- 🤖
  },
  ["Data collection is disabled. Use \"/qlt consent\" to change this."] = {
    ["enUS"] = true,
    ["deDE"] = "Die Datensammlung ist deaktiviert. Verwende \"/qlt consent\", um dies zu ändern.", -- 🤖
    ["esES"] = "La recopilación de datos está desactivada. Usa \"/qlt consent\" para cambiar esto.", -- 🤖
    ["esMX"] = "La recopilación de datos está desactivada. Usa \"/qlt consent\" para cambiar esto.", -- 🤖
    ["frFR"] = "La collecte de données est désactivée. Utilisez \"/qlt consent\" pour changer cela.", -- 🤖
    ["koKR"] = "데이터 수집이 비활성화되어 있습니다. \"/qlt consent\" 명령으로 변경할 수 있습니다.", -- 🤖
    ["ptBR"] = "A coleta de dados está desativada. Use \"/qlt consent\" para alterar isso.", -- 🤖
    ["ruRU"] = "Сбор данных отключён. Используйте \"/qlt consent\", чтобы изменить это.", -- 🤖
    ["zhCN"] = "数据收集已停用。使用 \"/qlt consent\" 可以更改此设置。", -- 🤖
    ["zhTW"] = "資料收集已停用。使用 \"/qlt consent\" 可以變更此設定。", -- 🤖
  },
  ["You declined data collection. If you change your mind, run \"/qlt consent\"."] = {
    ["enUS"] = true,
    ["deDE"] = "Du hast die Datensammlung abgelehnt. Wenn du deine Meinung änderst, führe \"/qlt consent\" aus.", -- 🤖
    ["esES"] = "Has rechazado la recopilación de datos. Si cambias de opinión, ejecuta \"/qlt consent\".", -- 🤖
    ["esMX"] = "Has rechazado la recopilación de datos. Si cambias de opinión, ejecuta \"/qlt consent\".", -- 🤖
    ["frFR"] = "Vous avez refusé la collecte de données. Si vous changez d'avis, exécutez \"/qlt consent\".", -- 🤖
    ["koKR"] = "데이터 수집을 거부했습니다. 생각이 바뀌면 \"/qlt consent\"를 실행하세요.", -- 🤖
    ["ptBR"] = "Você recusou a coleta de dados. Se mudar de ideia, execute \"/qlt consent\".", -- 🤖
    ["ruRU"] = "Вы отказались от сбора данных. Если передумаете, выполните \"/qlt consent\".", -- 🤖
    ["zhCN"] = "您拒绝了数据收集。如果您改变主意，请运行 \"/qlt consent\"。", -- 🤖
    ["zhTW"] = "您拒絕了資料收集。如果您改變主意，請執行 \"/qlt consent\"。", -- 🤖
  },
  ["Data collection is disabled (previously declined). Use \"/qlt consent\" to re-enable."] = {
    ["enUS"] = true,
    ["deDE"] = "Datensammlung ist deaktiviert (zuvor abgelehnt). Verwende \"/qlt consent\", um sie wieder zu aktivieren.", -- 🤖
    ["esES"] = "La recopilación de datos está desactivada (rechazada anteriormente). Usa \"/qlt consent\" para volver a activarla.", -- 🤖
    ["esMX"] = "La recopilación de datos está desactivada (rechazada anteriormente). Usa \"/qlt consent\" para volver a activarla.", -- 🤖
    ["frFR"] = "La collecte de données est désactivée (refusée précédemment). Utilisez \"/qlt consent\" pour la réactiver.", -- 🤖
    ["koKR"] = "데이터 수집이 비활성화되어 있습니다 (이전에 거부됨). \"/qlt consent\"로 다시 활성화하세요.", -- 🤖
    ["ptBR"] = "A coleta de dados está desativada (recusada anteriormente). Use \"/qlt consent\" para reativar.", -- 🤖
    ["ruRU"] = "Сбор данных отключён (ранее отклонён). Используйте \"/qlt consent\", чтобы включить снова.", -- 🤖
    ["zhCN"] = "数据收集已停用（之前已拒绝）。使用 \"/qlt consent\" 可重新启用。", -- 🤖
    ["zhTW"] = "資料收集已停用（先前已拒絕）。使用 \"/qlt consent\" 可重新啟用。", -- 🤖
  },
  ["Allow data collection"] = {
    ["enUS"] = true,
    ["deDE"] = "Datensammlung erlauben", -- 🤖
    ["esES"] = "Permitir la recopilación de datos", -- 🤖
    ["esMX"] = "Permitir la recopilación de datos", -- 🤖
    ["frFR"] = "Autoriser la collecte de données", -- 🤖
    ["koKR"] = "데이터 수집 허용", -- 🤖
    ["ptBR"] = "Permitir a coleta de dados", -- 🤖
    ["ruRU"] = "Разрешить сбор данных", -- 🤖
    ["zhCN"] = "允许收集数据", -- 🤖
    ["zhTW"] = "允許收集資料", -- 🤖
  },
}



for key, locales in pairs(consentLocales) do
  l10n.translations[key] = locales
end
