// DumpAsm.java <out file> <hex addr>...: the instruction listing of each function (read-only). Used where rea's own
// analysis has no function at the address (code reached only through function pointers; 2026-12-06 rule: Ghidra checks
// where rea cannot do the job). Hand-written; LOCAL output (game code).
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import java.io.*;

public class DumpAsm extends GhidraScript {
  @Override public void run() throws Exception {
    String[] a = getScriptArgs();
    try (PrintWriter w = new PrintWriter(new FileWriter(a[0]))) {
      for (int i = 1; i < a.length; i++) {
        Function f = getFunctionAt(toAddr(Long.parseLong(a[i], 16)));
        if (f == null) { w.println("== " + a[i] + ": no function"); continue; }
        w.println("== " + f.getEntryPoint());
        for (Instruction ins : currentProgram.getListing().getInstructions(f.getBody(), true))
          w.println(ins.getAddress() + ": " + ins);
      }
    }
  }
}
