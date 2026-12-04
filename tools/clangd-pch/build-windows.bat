@echo off
setlocal
set VERSION=23.1.0
set MAJOR=23
set "HERE=%~dp0"
if "%CLANGD_PCH_WORK%"=="" set "CLANGD_PCH_WORK=%USERPROFILE%\clangd-pch-build"
if "%CLANGD_PCH_DEST%"=="" set "CLANGD_PCH_DEST=%LOCALAPPDATA%\ide\clangd-pch"
for /f "usebackq delims=" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -prerelease -products * -property installationPath`) do set "VS=%%i"
if "%VS%"=="" (echo Visual Studio not found & exit /b 1)
call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set "PATH=%VS%\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin;%VS%\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja;%PATH%"
if not exist "%CLANGD_PCH_WORK%" mkdir "%CLANGD_PCH_WORK%"
cd /d "%CLANGD_PCH_WORK%" || exit /b 1
if exist src goto patch
curl -fsSL -o llvm-src.tar.xz https://github.com/llvm/llvm-project/releases/download/llvmorg-%VERSION%/llvm-project-%VERSION%.src.tar.xz || exit /b 1
tar -xf llvm-src.tar.xz || exit /b 1
ren llvm-project-%VERSION%.src src || exit /b 1
if exist applied.patch del applied.patch
:patch
fc /b "%HERE%clangd-pch.patch" applied.patch >nul 2>&1 && goto configure
cd src || exit /b 1
if exist ..\applied.patch git apply -R ..\applied.patch || exit /b 1
git apply "%HERE%clangd-pch.patch" || exit /b 1
cd .. || exit /b 1
copy /y "%HERE%clangd-pch.patch" applied.patch >nul || exit /b 1
:configure
cmake -G Ninja -S src\llvm -B build -DCMAKE_BUILD_TYPE=Release "-DLLVM_ENABLE_PROJECTS=clang;clang-tools-extra" -DLLVM_TARGETS_TO_BUILD=X86 -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF -DLLVM_INCLUDE_EXAMPLES=OFF -DCLANG_INCLUDE_TESTS=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF -DLLVM_APPEND_VC_REV=OFF -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded -DLLVM_ENABLE_RPMALLOC=ON -DCMAKE_C_FLAGS=/utf-8 -DCMAKE_CXX_FLAGS=/utf-8 || exit /b 1
ninja -C build clangd clang-resource-headers || exit /b 1
if exist "%CLANGD_PCH_DEST%" rmdir /s /q "%CLANGD_PCH_DEST%"
mkdir "%CLANGD_PCH_DEST%\bin" "%CLANGD_PCH_DEST%\lib\clang\%MAJOR%"
copy /y build\bin\clangd.exe "%CLANGD_PCH_DEST%\bin\" >nul || exit /b 1
xcopy /e /i /q /y build\lib\clang\%MAJOR%\include "%CLANGD_PCH_DEST%\lib\clang\%MAJOR%\include" >nul || exit /b 1
"%CLANGD_PCH_DEST%\bin\clangd.exe" --version
