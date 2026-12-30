// args: <functions> <com_calls.tsv> <com_calls_hand.tsv> <gl_calls.tsv> <gl_calls_hand.tsv> <glslots.tsv> <gl_protos.txt>
//   [check | check-nogl | nogl]
// GL: the decompiler ignores the stdcall slot typing for stack depth, so every GL slot call gets a
// call-site override too, with its real gl_protos prototype (one definition per slot); its purge in the balance check
// is the prototype's dwords (double = 2). COM and GL are separate tables so either class can be switched off (nogl) to
// bisect; `check-nogl` is the negative control (GL-calling functions that read the stack after a call must fail).
// Every survey exception must have a hand row (or `skip`): an undecided site aborts.
// COM calls, second pass. Writes a call-site override prototype (stdcall, `this` + args,
// int result) at every COM vtable call listed `ok` in com_calls.tsv (argc = the counted pushes, which agreed with the
// method table) and at every call in com_calls_hand.tsv with an argc (rows marked `skip` get none). Nothing else is
// changed. Then the balance check: in each listed function every path is walked with its stack depth (PUSH/POP,
// ADD/SUB ESP imm, MOV ESP,EBP / LEAVE back to the depth at MOV EBP,ESP, call purges: COM calls by the table, other
// indirect calls 0, direct calls the callee's stdcall purge); depths must agree where paths join and be 0 at every
// RET n. A function that does not balance aborts the run (nothing is saved: the script throws). With `check` as 4th
// argument only the balance check runs (read-only). Aborts unless the program is the EU bblit2.exe.
// reGranwich
//@category reGranwich
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.address.*;
import ghidra.program.model.data.*;
import ghidra.program.model.lang.Register;
import ghidra.program.model.pcode.HighFunctionDBUtil;
import ghidra.program.model.scalar.Scalar;
import ghidra.program.model.symbol.*;
import java.nio.file.*;
import java.util.*;

public class ApplyComCalls extends GhidraScript {
  // the program the tables are for, and its stack helper _chkstk (European 46cb10): decompile_all.py says both
  static final String WANTED = System.getenv("A2M_COM_SHA256");
  static final long CHKSTK = Long.parseLong(System.getenv("PORT_CHKSTK"), 16);
  Map<Address, Integer> argc = new HashMap<>();   // COM call site -> dwords popped (this + args)
  Set<Address> skip = new HashSet<>();            // indirect calls known not to be COM (caller cleans up)
  Map<Address, Integer> glDw = new HashMap<>();   // GL call site -> dwords popped
  Map<Address, String> glSite = new HashMap<>();  // GL call site -> GL name
  Map<String, String[]> protos = new HashMap<>();
  DataType gty(String t) {
    switch (t) { case "void": return VoidDataType.dataType; case "uint": return UnsignedIntegerDataType.dataType;
      case "int": return IntegerDataType.dataType; case "float": return FloatDataType.dataType;
      case "double": return DoubleDataType.dataType; case "byte": return ByteDataType.dataType;
      default: return new PointerDataType(VoidDataType.dataType); }
  }

  boolean isEsp(Object o) { return o instanceof Register && ((Register) o).getName().equalsIgnoreCase("ESP"); }
  boolean isEbp(Object o) { return o instanceof Register && ((Register) o).getName().equalsIgnoreCase("EBP"); }
  /** The register of a plain register operand (not a memory operand), else null. */
  Register reg(Instruction in, int op) {
    if (in.getNumOperands() <= op) return null;
    int ty = in.getOperandType(op);
    if ((ty & ghidra.program.model.lang.OperandType.REGISTER) == 0 || (ty & ghidra.program.model.lang.OperandType.DYNAMIC) != 0
        || (ty & ghidra.program.model.lang.OperandType.ADDRESS) != 0) return null;
    return in.getRegister(op);
  }
  long imm(Instruction in, int op) {
    for (Object x : in.getOpObjects(op)) if (x instanceof Scalar) return ((Scalar) x).getSignedValue();
    throw new RuntimeException("no immediate at " + in.getAddress());
  }

  /** Bytes a call pops (its callee's stdcall purge). */
  int purge(Instruction call) {
    Integer n = argc.get(call.getAddress());
    if (n != null) return 4 * n;
    Integer g = glDw.get(call.getAddress());
    if (g != null) return 4 * g;
    for (Reference r : call.getReferencesFrom()) {
      if (!r.getReferenceType().isCall() && !r.getReferenceType().isData()) continue;
      Address t = r.getToAddress();
      Function f = getFunctionAt(t);
      if (f == null) {   // CALL dword ptr [IAT slot]
        for (Reference r2 : getReferencesFrom(t)) if (r2.isExternalReference()) {
          Symbol s = getSymbolAt(r2.getToAddress());
          if (s != null && s.getObject() instanceof Function) f = (Function) s.getObject();
        }
      }
      if (f != null) {
        if (f.isThunk()) f = f.getThunkedFunction(true);
        int p = f.getStackPurgeSize();
        if (p == Function.UNKNOWN_STACK_DEPTH_CHANGE || p == Function.INVALID_STACK_DEPTH_CHANGE) {
          if (!f.isExternal()) return 0;
          String cc = f.getCallingConventionName();
          if ("__stdcall".equals(cc)) return 4 * f.getParameterCount();
          if ("__cdecl".equals(cc)) return 0;
          throw new RuntimeException("unknown purge of import " + f.getName() + " (" + cc + ") at " + call.getAddress());
        }
        return p;
      }
    }
    return 0;   // other indirect calls (function pointers in game data): cdecl
  }

  /** Walks every path of fn; returns a problem description or null. */
  String balance(Function fn) {
    Map<Address, Integer> depth = new HashMap<>();
    Deque<Object[]> work = new ArrayDeque<>();
    work.add(new Object[] {fn.getEntryPoint(), 0, null});
    while (!work.isEmpty()) {
      Object[] w = work.poll();
      Address a = (Address) w[0]; int d = (Integer) w[1]; Integer ebp = (Integer) w[2];
      while (true) {
        Integer seen = depth.get(a);
        if (seen != null) { if (seen != d) return "depth " + seen + " vs " + d + " at " + a; break; }
        depth.put(a, d);
        Instruction in = getInstructionAt(a);
        if (in == null || !fn.getBody().contains(a)) return "left the function at " + a;
        String mn = in.getMnemonicString().toUpperCase();
        Register r0 = reg(in, 0), r1 = reg(in, 1);
        Object[] o0 = r0 == null ? new Object[0] : new Object[] {r0};
        if (mn.equals("PUSH")) d += 4;
        else if (mn.equals("POP")) { d -= 4; if (o0.length == 1 && isEsp(o0[0])) return "POP ESP at " + a; }
        else if (mn.equals("PUSHAD")) d += 32;
        else if (mn.equals("POPAD")) d -= 32;
        else if (mn.equals("PUSHFD")) d += 4;
        else if (mn.equals("POPFD")) d -= 4;
        else if (mn.equals("LEAVE")) { if (ebp == null) return "LEAVE without frame at " + a; d = ebp - 4; ebp = null; }
        else if ((mn.equals("ADD") || mn.equals("SUB")) && o0.length == 1 && isEsp(o0[0])) d += (mn.equals("SUB") ? 1 : -1) * (int) imm(in, 1);
        else if (mn.equals("MOV") && o0.length == 1 && isEbp(o0[0]) && r1 != null && isEsp(r1)) ebp = d;
        else if (mn.equals("MOV") && o0.length == 1 && isEsp(o0[0])) { if (ebp == null) return "MOV ESP without frame at " + a; d = ebp; }
        else if (mn.equals("LEA") && o0.length == 1 && isEsp(o0[0])) return "LEA ESP at " + a;
        // stack alignment inside an EBP frame: the MOV ESP,EBP / LEAVE before RET restores it; pushes after it are relative
        else if (mn.equals("AND") && o0.length == 1 && isEsp(o0[0])) { if (ebp == null) return "AND ESP without frame at " + a; }
        else { for (Object x : in.getResultObjects()) if (isEsp(x) && !in.getFlowType().isCall() && !mn.startsWith("RET")) return "unmodelled ESP write at " + a + ": " + in; }
        if (in.getFlowType().isCall()) {
          // _chkstk (EU 0x46cb10): allocates the frame size held in EAX (MOV EAX, imm right before)
          boolean chk = false;
          for (Address t2 : in.getFlows()) if (t2.getOffset() == CHKSTK) chk = true;
          if (chk) {
            Instruction pv = in.getPrevious();
            if (pv == null || !pv.getMnemonicString().equalsIgnoreCase("MOV") || reg(pv, 0) == null || !reg(pv, 0).getName().equalsIgnoreCase("EAX"))
              return "_chkstk without MOV EAX, imm at " + a;
            d += (int) imm(pv, 1);
          }
          d -= purge(in);
          if (in.getFlowType().isTerminal()) break;   // a non-returning call
        }
        if (mn.startsWith("RET")) { if (d != 0) return "depth " + d + " at " + mn + " " + a; break; }
        if (in.getFlowType().isJump()) {
          for (Address t : in.getFlows()) if (fn.getBody().contains(t)) work.add(new Object[] {t, d, ebp});
          else return "jump out of the function at " + a;
          if (!in.getFlowType().isConditional()) break;
        }
        if (in.getFlowType().isTerminal() && !in.getFlowType().isCall()) break;
        a = in.getFallThrough();
        if (a == null) break;
      }
    }
    return null;
  }

  List<String[]> rows(String path) throws Exception {
    List<String[]> r = new ArrayList<>();
    for (String l : Files.readAllLines(Paths.get(path))) { if (l.isBlank() || l.startsWith("#")) continue; r.add(l.split("\t")); }
    return r;
  }

  public void run() throws Exception {
    String sha = currentProgram.getExecutableSHA256();
    if (sha == null || !sha.equalsIgnoreCase(WANTED)) throw new RuntimeException("not the program the tables are for: " + sha);
    String[] a = getScriptArgs();
    String mode = a.length > 7 ? a[7] : "";
    boolean checkOnly = mode.startsWith("check"), noGl = mode.endsWith("nogl");
    Map<Address, String[]> hand = new HashMap<>();
    for (String[] r : rows(a[2])) hand.put(toAddr(Long.parseLong(r[0], 16)), r);
    List<String> undecided = new ArrayList<>();
    for (String[] r : rows(a[1])) {
      Address c = toAddr(Long.parseLong(r[1], 16));
      String[] h = hand.get(c);
      if (h != null) { if (h[1].equals("skip")) skip.add(c); else argc.put(c, Integer.parseInt(h[1])); }
      else if (r[5].equals("ok")) argc.put(c, Integer.parseInt(r[3]));
      else undecided.add("COM " + r[1]);
    }
    for (String l : Files.readAllLines(Paths.get(a[6]))) { l = l.trim(); if (l.isEmpty() || l.startsWith("#")) continue;
      String[] f = l.split("\\s+"); protos.put(f[0], f); }
    if (!noGl) {
      Map<Address, String[]> ghand = new HashMap<>();
      for (String[] r : rows(a[4])) ghand.put(toAddr(Long.parseLong(r[0], 16)), r);
      for (String[] r : rows(a[3])) {
        Address c = toAddr(Long.parseLong(r[1], 16));
        String[] h = ghand.get(c);
        int dw;
        if (h != null) dw = Integer.parseInt(h[1]);
        else if (r[6].equals("ok")) dw = Integer.parseInt(r[5]);
        else { undecided.add("GL " + r[1]); continue; }
        if (!protos.containsKey(r[3])) throw new RuntimeException("no prototype for " + r[3]);
        glDw.put(c, dw); glSite.put(c, r[3]);
      }
    }
    if (!undecided.isEmpty()) throw new RuntimeException("undecided sites: " + undecided);
    List<Function> fns = new ArrayList<>();
    for (String l : Files.readAllLines(Paths.get(a[0]))) {
      l = l.trim(); if (l.isEmpty() || l.startsWith("#")) continue;
      Function f = getFunctionAt(toAddr(Long.parseLong(l, 16)));
      if (f == null) throw new RuntimeException("no function at " + l);
      fns.add(f);
    }
    Set<Function> withSites = new HashSet<>();
    for (Address c : argc.keySet()) withSites.add(getFunctionContaining(c));
    for (Address c : glSite.keySet()) withSites.add(getFunctionContaining(c));
    for (String[] r : rows(a[3])) withSites.add(getFunctionContaining(toAddr(Long.parseLong(r[1], 16))));
    fns.retainAll(withSites);
    List<String> bad = new ArrayList<>();
    for (Function f : fns) { String p = balance(f); if (p != null) bad.add(f.getEntryPoint() + ": " + p); }
    if (!bad.isEmpty()) { for (String b : bad) println("UNBALANCED " + b); throw new RuntimeException(bad.size() + " function(s) do not balance"); }
    println("ApplyComCalls: all " + fns.size() + " functions balance with " + argc.size() + " COM call sites");
    if (checkOnly) return;
    int n = 0;
    for (Map.Entry<Address, Integer> e : argc.entrySet()) {
      Function f = getFunctionContaining(e.getKey());
      if (f == null) throw new RuntimeException("no function contains " + e.getKey());
      FunctionDefinitionDataType sig = new FunctionDefinitionDataType("com_" + e.getKey().toString());
      ParameterDefinition[] ps = new ParameterDefinition[e.getValue()];
      ps[0] = new ParameterDefinitionImpl("this", new PointerDataType(VoidDataType.dataType), null);
      for (int i = 1; i < ps.length; i++) ps[i] = new ParameterDefinitionImpl("a" + i, UnsignedIntegerDataType.dataType, null);
      sig.setArguments(ps);
      sig.setReturnType(IntegerDataType.dataType);
      sig.setCallingConvention("__stdcall");
      HighFunctionDBUtil.writeOverride(f, e.getKey(), sig);
      n++;
    }
    Map<String, FunctionDefinitionDataType> glDefs = new HashMap<>();
    int ng = 0;
    for (Map.Entry<Address, String> e : glSite.entrySet()) {
      String[] p = protos.get(e.getValue());
      FunctionDefinitionDataType fd = glDefs.get(e.getValue());
      if (fd == null) {
        fd = new FunctionDefinitionDataType("gl_" + e.getValue());
        fd.setReturnType(gty(p[1]));
        ParameterDefinition[] ps = new ParameterDefinition[p.length - 2];
        for (int i = 2; i < p.length; i++) ps[i - 2] = new ParameterDefinitionImpl("p" + (i - 2), gty(p[i]), null);
        fd.setArguments(ps); fd.setCallingConvention("__stdcall");
        glDefs.put(e.getValue(), fd);
      }
      Function f = getFunctionContaining(e.getKey());
      HighFunctionDBUtil.writeOverride(f, e.getKey(), fd);
      ng++;
    }
    println("ApplyComCalls: " + n + " COM and " + ng + " GL call-site overrides written");
  }
}
