---@class QuestieTraceCore
local Core = QuestieTraceCore

---@type l10n
local l10n = Core.l10n

local consentLocales = {
  ["Allow QuestieTrace to record gameplay, including positions, loot, Questie settings and group quest progress? Group members get numbers that reset with each recording. Data stays on this device unless you share it."] = {
    ["enUS"] = true,
    ["deDE"] = "Darf QuestieTrace Spieldaten wie Positionen, Beute, Questie-Einstellungen und den Questfortschritt der Gruppe aufzeichnen? Gruppenmitglieder erhalten für jede Aufnahme neue Nummern. Die Daten bleiben auf diesem Gerät, bis du sie teilst.", -- 🤖
    ["esES"] = "¿Permites que QuestieTrace registre posiciones, botín, ajustes de Questie y progreso de misiones del grupo? Los miembros se numeran de nuevo en cada grabación. Los datos se quedan en este dispositivo salvo que los compartas.", -- 🤖
    ["esMX"] = "¿Permites que QuestieTrace registre posiciones, botín, ajustes de Questie y progreso de misiones del grupo? Los miembros se numeran de nuevo en cada grabación. Los datos se quedan en este dispositivo a menos que los compartas.", -- 🤖
    ["frFR"] = "Autoriser QuestieTrace à enregistrer les positions, le butin, les réglages de Questie et la progression des quêtes du groupe ? Les membres sont renumérotés à chaque enregistrement. Les données restent sur cet appareil sauf si vous les partagez.", -- 🤖
    ["koKR"] = "QuestieTrace에서 위치, 전리품, Questie 설정, 파티 퀘스트 진행 상황 등 게임 플레이 데이터를 기록하도록 허용할까요? 파티원 번호는 기록할 때마다 새로 부여됩니다. 공유하지 않는 한 데이터는 이 기기에만 저장됩니다.", -- 🤖
    ["ptBR"] = "Permitir que o QuestieTrace registre posições, saques, configurações do Questie e progresso das missões do grupo? Os membros são renumerados a cada gravação. Os dados ficam neste dispositivo, a menos que você os compartilhe.", -- 🤖
    ["ruRU"] = "Разрешить QuestieTrace записывать координаты, добычу, настройки Questie и ход выполнения заданий группы? Участники группы нумеруются заново при каждой записи. Данные останутся на этом устройстве, пока вы ими не поделитесь.", -- 🤖
    ["zhCN"] = "允许 QuestieTrace 记录位置、战利品、Questie 设置和小队任务进度等游戏数据吗？每次记录都会为队员重新编号。除非你主动分享，否则数据只会保存在此设备上。", -- 🤖
    ["zhTW"] = "允許 QuestieTrace 記錄位置、戰利品、Questie 設定和隊伍任務進度等遊戲資料嗎？每次記錄都會為隊員重新編號。除非你主動分享，否則資料只會保存在此裝置上。", -- 🤖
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
