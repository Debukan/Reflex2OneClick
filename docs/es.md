# Reflex2OneClick 0.7.0 Beta

[English](../README.md) · [Русский](ru.md) · **Español**

Reflex2OneClick instala Reflex2Warp o MFG Unlock en juegos de Windows x64. La primera vez se abre en inglés. Selecciona **Settings → Language → Español**. La aplicación guarda el idioma para la próxima sesión. Los diagnósticos técnicos y algunos errores pueden aparecer en inglés.

## Full o Lite

- **Full** (`reflex2oneclick.exe`) mide FPS y latencia del PC en directo mediante el servicio NVIDIA FrameView SDK. Si hay datos disponibles, identifica la versión del mod y el estado de Frame Warp durante la medición.
- **Lite** (`reflex2oneclick-lite.exe`) funciona sin el SDK. Importa informes CSV de FrameView y añade una etiqueta para identificar el mod y el estado de Frame Warp.

Si falta el SDK en Full, elige **Ajustes → Instalar FrameView SDK mediante NVIDIA App**. El botón también aparece en **Estadísticas**. Full descarga el instalador oficial (176 MiB), comprueba su SHA-256 y abre el asistente de NVIDIA. También instala o actualiza NVIDIA App y puede pedir permisos de administrador. Pulsa **Volver a comprobar** si el estado no cambia. Si ya tienes el SDK, verás su estado en Ajustes.

Ambas ediciones instalan los mismos componentes y permiten analizar ReShade.log, comparar mediciones y exportar CSV. Comparten ajustes e historial. Cierra una antes de abrir la otra. Las actualizaciones mantienen la edición elegida.

## Instalación

Busca el ZIP de Windows x64 marcado como **Pre-release** en [Releases](https://github.com/Debukan/Reflex2OneClick/releases). Si todavía no hay un paquete publicado, puedes [compilar desde el código fuente](../README.md#build-and-cli). Extrae el ZIP en una carpeta con permisos de escritura y abre el ejecutable de tu edición.

1. Usa una GPU GeForce RTX y un juego de 64 bits con DirectX 12 y DLSS Super Resolution. Juega sin conexión y evita juegos con sistemas antitrampas. Cierra el juego antes de instalar.
2. Elige el juego en **Juegos**. Si falta, pulsa **Añadir juego**. Comprueba el ejecutable y la carpeta de DLSS en **Instalación**.
3. Selecciona un mod y pulsa **Instalar Reflex 2**. La aplicación descarga los componentes por separado y verifica sus hashes. Si ya tienes ReShade, se requiere soporte completo para complementos.
4. Activa DLSS Super Resolution en el juego. Prueba el modo ventana o sin bordes.

| Mod | Controles |
| --- | --- |
| Reflex2Warp | F8 activa o desactiva Frame Warp. Para calibrar el ratón, pulsa F9, gira 360 grados y vuelve a pulsar F9. |
| MFG Unlock | Pulsa Ctrl + Inicio y abre **Latency → Frame Warp**. Reinicia el juego después de cambiar la opción. Mueve el ratón unos segundos para calibrar. |

Comprueba el minimapa, los subtítulos y los bordes del personaje al girar. Algunos juegos muestran distorsiones del HUD. Puedes cambiar de mod sin perder los ajustes de cada uno.

## Ajustes y estadísticas

En **Instalación → Ajustes del mod** revisa los cambios y pulsa **Guardar en el juego**. Se crea una copia del INI existente. **Restaurar copia** permite recuperar la configuración anterior.

![Comparación de dos mediciones de ejemplo](statistics-es.png)

Los valores de la captura son ficticios. Para comparar, usa la misma escena, movimiento de cámara, configuración de DLSS y límite de FPS.

1. En Full, inicia el juego seleccionado. En **Estadísticas**, añade una etiqueta y pulsa **Medir · 30 muestras**. Vuelve al juego y mantenlo en primer plano durante 30 segundos. En Lite, usa **Importar CSV** para abrir un informe de FrameView.
2. Marca **A** como referencia y **B** como comparación. El resultado es B menos A. La latencia del PC excluye el ratón y la pantalla. Esta medida puede no reflejar la corrección de la cámara.
3. **INI** indica que solo se conoce el ajuste guardado. Si aparece **Cambió** o **Conflicto**, reinicia el juego y repite la medición sin cambiar los ajustes.
4. **Importar CSV** lee informes de NVIDIA FrameView. **Exportar CSV** guarda las mediciones del juego en un formato distinto, con coma decimal y punto y coma como separador.

## Recuperación y desinstalación

Si una operación se interrumpe, cierra el juego y elige el mismo ejecutable. Pulsa **Instalación → Restaurar archivos anteriores**. Conserva la carpeta `%LOCALAPPDATA%\reflex2oneclick\recovery` hasta que termine la recuperación.

**Desinstalar** conserva los ajustes y ReShade. **Eliminar también ReShade** solo elimina la copia gestionada por la aplicación si otros complementos no la necesitan. Revisa los archivos manuales antes de incluirlos.

## Actualizaciones y privacidad

**Ajustes → Buscar actualizaciones** consulta las versiones estables de la aplicación. Esta beta podrá actualizarse a la versión estable 0.7.0. Al iniciar, la aplicación comprueba por separado las versiones de los mods en GitHub. Tú decides si instalarlas.

Los ajustes, notas y mediciones se guardan en el equipo. Las consultas sobre carátulas y API gráficas pueden enviar el identificador de Steam del juego a Steam y PCGamingWiki. Revisa las rutas y los datos personales antes de compartir informes.
