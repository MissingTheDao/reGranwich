// The other edition's program next to the European one: what Ghidra finds by itself in one and not in the other. Argument: a file of lines
//   not-a-function <address>   a data word looks like a pointer into the middle of a function
//   function <address>         and the place where the European program is cut there
//   data <address> <bytes>     the size of a variable
import ghidra.app.script.GhidraScript; import ghidra.program.model.address.*; import ghidra.program.model.data.*;
import ghidra.app.cmd.function.CreateFunctionCmd; import ghidra.app.cmd.disassemble.DisassembleCommand; import java.nio.file.*;
public class EditionFix extends GhidraScript { public void run() throws Exception {
  int n=0;
  for (String l : Files.readAllLines(Paths.get(getScriptArgs()[0]))) {
    if (l.isBlank() || l.startsWith("#")) continue; String[] w=l.trim().split("\\s+"); Address a=toAddr(Long.parseLong(w[1],16)); boolean ok;
    switch (w[0]) {
      case "not-a-function": ok=getFunctionAt(a)!=null; if (ok) removeFunctionAt(a); break;
      case "function": new DisassembleCommand(a,null,true).applyTo(currentProgram,monitor); ok=getFunctionAt(a)!=null || new CreateFunctionCmd(a).applyTo(currentProgram,monitor); break;
      case "again": removeFunctionAt(a); ok=new CreateFunctionCmd(a).applyTo(currentProgram,monitor); break;   // its body, now that a wrong neighbour is gone
      case "data": { int s=Integer.parseInt(w[2]); clearListing(a,a.add(s-1)); createData(a, Undefined.getUndefinedDataType(s)); ok=getDataAt(a)!=null && getDataAt(a).getLength()==s; break; }
      default: throw new RuntimeException("SCRIPT ERROR what is this: "+l); }
    if (!ok) throw new RuntimeException("SCRIPT ERROR not done: "+l); n++; }
  analyzeChanges(currentProgram); println("EditionFix "+n);
}}
