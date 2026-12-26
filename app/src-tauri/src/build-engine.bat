@echo off
rem Written by Strata Desk. Builds the Strata checkout given as %1, same flags as C:\AI\build-sm89.bat and build-q4lite-sm89.bat.
set "TMP=C:\AI\tmp"
set "TEMP=C:\AI\tmp"
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
set "CUDA_PATH=C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.5"
set "PATH=%CUDA_PATH%\bin;%PATH%"
set "JOBS=%~2"
if not defined JOBS set "JOBS=6"
cd /d "%~1" || exit /b 1
cmake -S engine -B build-sm89 -G Ninja -DCMAKE_BUILD_TYPE=Release -DSTRATA_ENABLE_CUDA=ON -DSTRATA_NATIVE_EXPERTS=ON -DSTRATA_BUILD_TESTS=OFF -DSTRATA_PORTABLE=OFF -DSTRATA_GEOMETRY=q4_lite -DCMAKE_CUDA_ARCHITECTURES=89-real || exit /b 2
cmake --build build-sm89 --target strata -j %JOBS% || exit /b 3
rem the Compact engine is optional: without it the Compact profiles stay on the original build
rem without it MSVC rejects constants used in lambdas (C2131 in r9700_q4_draft.hpp), and the Compact engine never builds
set "CL=/Zc:lambda"
cmake -S engine/src/q4lite -B build-q4lite-sm89 -G Ninja -DCMAKE_BUILD_TYPE=Release -DQ4LITE_CUDA_ARCH=89 -DQ4LITE_BW_Q4=ON && cmake --build build-q4lite-sm89 --target strata-q4-lite -j %JOBS%
if errorlevel 1 echo Q4LITE_FAILED
echo BUILD_OK
exit /b 0
