<p align="center">
  <img src="icon.svg" width="104" alt="Termhaus" />
</p>

<h1 align="center">Termhaus</h1>

<p align="center">
  <strong>Una terminal nativa de Windows que abre directamente en PowerShell.</strong><br>
  Un solo panel, sin telemetría. Hecha con Rust, GPUI y ConPTY.
</p>

<p align="center">
  <a href="REVIEW.md">Pruebas del primer hito</a> ·
  <a href="#compilar-desde-el-código-fuente">Compilar desde el código fuente</a> ·
  <a href="README.md">Read in English</a>
</p>

<p align="center">
  <img src="demo.svg" width="1000" alt="Ejemplo ilustrado de una sesión de PowerShell. Puedes probar el mismo bucle al abrir la terminal." /><br>
  <sub>Ejemplo ilustrado de una sesión de PowerShell. Puedes probar el mismo bucle al abrir la terminal.</sub>
</p>

Termhaus abre PowerShell 7 si encuentra `pwsh.exe`. En caso contrario usa Windows PowerShell. En este primer hito puedes escribir comandos y cambiar el tamaño de la ventana. Quedan pendientes las pestañas, los ajustes, el desplazamiento por el historial, la selección con el ratón y el portapapeles.

## Pruébalo

Después de compilar, escribe esta línea en la terminal. Prueba también a cambiar el tamaño de la ventana mientras un comando largo imprime texto.

```powershell
1..3 | ForEach-Object { "Hello, $_" }
```

La [revisión del primer hito](REVIEW.md) recoge pruebas con Codex y Claude Code en Windows 11. También documenta dos problemas de dibujo. Algunos emoji compuestos se separan y las fuentes de sustitución pueden dejar huecos en los bordes de las tablas.

## Compilar desde el código fuente

Necesitas Windows 10 u 11 de 64 bits, [Rust estable](https://rustup.rs) con MSVC y las herramientas de C++ de Visual Studio con el SDK de Windows. Los scripts usan PowerShell 7.

```powershell
git clone https://github.com/edzondev/termhaus.git
cd termhaus
cargo build --release --locked
.\target\release\termhaus.exe
```

Por defecto se usa el host de consola de Windows. Para probar una versión más reciente de ConPTY de Microsoft, ejecuta `pwsh scripts/fetch-conpty.ps1`. Descarga y verifica `conpty.dll` y `OpenConsole.exe` y los coloca junto al ejecutable.

Para compartir una compilación, ejecuta `pwsh scripts/package.ps1`. El ZIP de `target\dist` incluye las licencias. Mantén juntos el ejecutable, la DLL y el host de consola.

## Cómo funciona

[GPUI](https://www.gpui.rs) dibuja la ventana, [alacritty_terminal](https://crates.io/crates/alacritty_terminal) mantiene la cuadrícula de caracteres y ConPTY conecta la terminal con PowerShell.

Al cerrar la ventana, normalmente terminan la consola y sus procesos hijos. Windows puede dejar las apps de Microsoft Store fuera del grupo de procesos de Termhaus. Si tu PowerShell viene de la Store, un servidor oculto o una app con ventana propia pueden seguir abiertos. Ciérralos por separado cuando termines.

## Pruebas y memoria

```powershell
pwsh scripts/check.ps1
pwsh scripts/measure-idle-ram.ps1
```

El primer script revisa formato, análisis estático, pruebas y compilación de lanzamiento. El segundo mide solo `termhaus.exe` después de abrir PowerShell. Tanto la memoria residente como la privada deben estar por debajo de 100 MiB. La medición excluye PowerShell y el host de consola.

En el [equipo de prueba con Windows 11](REVIEW.md) y una RTX 4060, el proceso en reposo usó **57–66 MiB** de memoria residente y **70–74 MiB** de memoria privada. El controlador gráfico influye en ambas cifras.

## Licencia

[MIT](LICENSE). Consulta los [avisos de terceros](THIRD-PARTY-NOTICES.txt) para los componentes incluidos.
