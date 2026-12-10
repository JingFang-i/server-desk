; 协议激活的桌面通知使用固定应用标识，使通知中心能保留横幅。
!define SD_NOTIFY_KEY "Software\Classes\AppUserModelId\com.qsmx.serverdesk"

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "${SD_NOTIFY_KEY}" "DisplayName" "ServerDesk"
  WriteRegStr SHCTX "${SD_NOTIFY_KEY}" "CustomActivator" "{67BE57D4-6E73-4626-B1C7-A81006DE126E}"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue SHCTX "${SD_NOTIFY_KEY}" "CustomActivator"
  DeleteRegValue SHCTX "${SD_NOTIFY_KEY}" "DisplayName"
  DeleteRegKey /ifempty SHCTX "${SD_NOTIFY_KEY}"
!macroend
