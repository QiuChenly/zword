"""Compile Studio's native SB API adapter. No target or test input is embedded."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = Path('/Volumes/data/Code/HirakiLLVM/llvm')
TOOLS = Path('/Volumes/data/Gccs/LLVM-Hiraki-QiuChenly-24.0.0git.xctoolchain/usr')


def observer(out):
    source = Path(__file__).resolve().parent
    out.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        subprocess.run([sys.executable,'-I','-B',SOURCE/'lldb/scripts/generate-sbapi-dwarf-enum.py',
                        SOURCE/'llvm/include/llvm/BinaryFormat/Dwarf.def','-o',work/'lldb/API/SBLanguages.h'],check=True)
        sdk = subprocess.check_output(['xcrun','--sdk','macosx','--show-sdk-path'],text=True).strip()
        subprocess.run([TOOLS/'bin/clang++','-arch','x86_64','-isysroot',sdk,'-std=c++17','-O2','-fobjc-arc',
                        '-I',work,'-I',SOURCE/'lldb/include','-I',SOURCE/'llvm/include','-L',TOOLS/'lib',
                        '-Wl,-rpath,'+str(TOOLS/'lib'),'-llldb','-framework','Foundation',source/'live.mm','-o',out/'Observer'],check=True)
        subprocess.run(['/usr/bin/codesign','--force','--sign','-',out/'Observer'],check=True)


if __name__ == '__main__':
    observer(Path(sys.argv[1]))
