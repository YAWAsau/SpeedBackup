# SpeedBackup

[繁體中文](../../README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md) · [Русский](README.ru.md) · [Bahasa Indonesia](README.id.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [日本語](README.ja.md)

Herramienta para hacer copias de seguridad y restaurar aplicaciones y datos de Android.

**Android 9+ · arm64 · Root** (Magisk / KernelSU / KernelSU Next / APatch)

[SpeedBackup v1760 APK](https://github.com/YAWAsau/SpeedBackup/releases/download/v1760/SpeedBackup-v1760.apk) · [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) · [Ayudar a traducir (Crowdin)](https://crowdin.com/project/speedbackup)

1. Instala el APK de GitHub Releases, abre SpeedBackup y concede acceso root.
2. Mantén pulsado el estado de conexión en la pestaña de funciones para elegir el almacenamiento local, SMB/WebDAV o una unidad OTG montada.
3. Puedes guardar solo el APK o incluir los datos de la aplicación. Para restaurar desde OTG, elige la unidad y usa la restauración local.

## Copias, restauración y gestión

Comprueba el usuario de Android y el destino. Selecciona aplicaciones, mensajes o el historial de llamadas. Guarda una copia aparte antes de restaurar, ya que se pueden sobrescribir datos. Si cambias las credenciales, vuelve a verificar el servidor.

**Ubicación de copia y restauración** — La selección de OTG se aplica a la sesión actual, incluidas la gestión y las estadísticas. Usa exFAT y espera a que termine la tarea antes de retirar la unidad. FAT32 solo permite explorar carpetas.

**Copia programada** — De forma predeterminada se omiten las aplicaciones que reproducen audio. Las tareas programadas admiten reintentos y Live Updates (Android 16+). Consulta el motivo del aplazamiento en el historial y revisa los fallos y las tareas pendientes en el resumen. Si quieres incluir el reproductor en la copia, pausa primero la reproducción. Si la unidad se desconecta, vuelve a conectarla y revisa el registro antes de reintentar la operación.

## Ocho idiomas y dos estilos de interfaz

Elige el idioma y el estilo Miuix o Material en los ajustes. El tema permite cambiar los colores, el contraste y el fondo de pantalla. Usa un fondo estático y desactiva los colores dinámicos para elegir un color. El negro puro para OLED requiere un tema oscuro estático. En Acerca de se muestran los servicios en segundo plano y las versiones de los componentes.

## Ajustes y diagnóstico

- Funciones → Copia de seguridad → Copiar apps
- Funciones → Restaurar / Restauración local → Restaurar copia
- Funciones → Gestor de copias
- Funciones → Copia programada → Mostrar Live Updates
- Ajustes → Idioma de la interfaz
- Ajustes → Tema
- Ajustes → Acerca de → Servicios en segundo plano
- Ajustes → Acerca de → Estado del procesamiento de eventos
- Ajustes → Acerca de → Versiones de los componentes integrados

[SMB / WebDAV](../USER_GUIDE.md#remote-auth) · [Wi-Fi / SMS / MMS](../TELEPHONY_WIFI.md#使用) · [AppState](../ARCHITECTURE.md#restore-guards)

[Documentación técnica en chino tradicional](../USER_GUIDE.md) · [FAQ](../FAQ.md) · [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)

## Colaboradores y licencia

[SpeedBackup](../../README.md#鳴謝) · [GNU GPL v3.0](../../LICENSE) · [Samba](../../third_party/samba/README.md) · [GNU tar](../../third_party/gnu-tar/README.md) · [Build](../BUILDING.md) · [v1760](../history/RELEASE_NOTES.md#v1760)
