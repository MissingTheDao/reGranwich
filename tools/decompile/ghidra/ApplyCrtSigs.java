// args: <sigs file>: lines "<entry hex> <return> <param>... [...]" (types: void int uint ptr double longlong ushort byte; "..." =
// varargs). Commits these full prototypes (cdecl, user-defined) before a re-decompile, so callers keep the C library's
// return values and every pushed argument (Ghidra typed fopen/fread/malloc... void). reGranwich.
//@category reGranwich
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.data.*;
import ghidra.program.model.symbol.SourceType;
import java.nio.file.*;

public class ApplyCrtSigs extends GhidraScript {
  DataType ty(String s) {
    switch (s) {
      case "void": return VoidDataType.dataType;
      case "int": return IntegerDataType.dataType;
      case "uint": return UnsignedIntegerDataType.dataType;
      case "ptr": return new PointerDataType(VoidDataType.dataType);
      case "double": return DoubleDataType.dataType;
      case "longlong": return LongLongDataType.dataType;
      case "ushort": return UnsignedShortDataType.dataType;
      case "byte": return ByteDataType.dataType;
      default: throw new RuntimeException("type " + s);
    }
  }
  public void run() throws Exception {
    int n = 0;
    for (String l : Files.readAllLines(Paths.get(getScriptArgs()[0]))) {
      l = l.trim(); if (l.isEmpty() || l.startsWith("#")) continue;
      String[] f = l.split("\\s+");
      // `import:<Name> ret params... [stdcall]`: an imported (external) function's prototype (2026-12-05, reGranwich:
      // DirectInputCreateA had none, so Ghidra mistracked the stack of 0x40ee50 after the call)
      boolean std = f[f.length - 1].equals("stdcall");
      if (std) f = java.util.Arrays.copyOf(f, f.length - 1);
      Function fn = null;
      if (f[0].startsWith("import:")) {
        String name = f[0].substring(7);
        for (Function e : currentProgram.getFunctionManager().getExternalFunctions()) if (e.getName().equals(name)) fn = e;
        if (fn == null) throw new RuntimeException("no imported function " + name);
      } else fn = getFunctionAt(toAddr(Long.parseLong(f[0], 16)));
      if (fn == null) throw new RuntimeException("no function at " + f[0]);
      boolean va = f[f.length - 1].equals("...");
      int np = f.length - 2 - (va ? 1 : 0);
      ParameterImpl[] ps = new ParameterImpl[np];
      for (int i = 0; i < np; i++) ps[i] = new ParameterImpl("param_" + (i + 1), ty(f[i + 2]), currentProgram);
      fn.setCallingConvention(std ? "__stdcall" : "__cdecl");
      fn.replaceParameters(Function.FunctionUpdateType.DYNAMIC_STORAGE_ALL_PARAMS, true, SourceType.USER_DEFINED, ps);
      fn.setReturnType(ty(f[1]), SourceType.USER_DEFINED);
      fn.setVarArgs(va);
      fn.setSignatureSource(SourceType.USER_DEFINED);
      n++;
    }
    println("ApplyCrtSigs: " + n + " prototypes");
  }
}
