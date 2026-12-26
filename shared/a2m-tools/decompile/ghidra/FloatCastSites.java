// args: <function list (hex entry per line, # comments)> <out tsv> [<token dump dir>]   (plain program state)
// A port whose generation decompile is made in a prepared state (RenderDecomp: GL slots, CRT storage, commits) gets the
// same rows from RenderDecomp's optional <sites.tsv> argument, which calls sites() on the very result it writes out.
// Site check for c2rs --narrow-casts (a2m 2026-12-06): the rule rounds an explicit narrowing cast in the
// decompile text, (float) of a double / float10 value, to f32. That is right only where the original rounds there: an
// fst / fstp to a 4-byte memory operand at the address of the cast's defining p-code op. This script lists
//   text  <entry> <sha256 of getC()+"\n">                      the text the rows refer to (compare with c2rs' input)
//   (lines are lines of the written .c file: getC() + "\n")
//   cast  <entry> <line> <rank> <addr> <instruction> <ok|FAIL> <printed>
//         every FLOAT2FLOAT op of the high p-code that narrows (output 4 bytes, input wider), per text line where it is
//         printed (rank = its order among such ops on that line, the order c2rs' --narrow-report uses); printed = the
//         text of the token that carries the op. ok = fst/fstp with a dword memory operand at the op's address.
//   cast80 <entry> <line> <rank> <addr> <instruction> <ok|FAIL> <printed> <reload>   (a2m 2026-12-07, c2rs --x87-ext)
//         the same for every FLOAT2FLOAT op from 10 to 8 bytes (a (double) of a float10), ranked among such ops on the
//         line (c2rs' --x87-cast-report order); ok = fst/fstp with a qword memory operand at the op's address.
//   <reload> (last column of cast and cast80 rows, a2m 2026-12-07): for an ok store to a stack slot, `reload` when an
//         x87 or integer instruction reads the slot back before the next store to it (straight-line scan, as for spill
//         rows), `noreload` when nothing does; `mem` for a store through another register; `-` when not ok. A float10
//         cast rounds only where the value is stored AND read back (c2rs --x87-ext; narrowcheck.py --x87).
//   spill <entry> <store addr> <instruction> <slot> <reload addrs> <stored> <read> <producer instruction>
//         the inverse check: every fst/fstp dword to a stack slot that an fld dword of the same function reads back
//         (stack slots by ESP depth / EBP offset). status: see the comment at the status code below.
// Why Ghidra headless and not rea: rea's pseudocode has no per-operation addresses.
// Read-only. Run on the program state the c2rs inputs were made from (pins applied).
//@category a2m
import ghidra.app.script.GhidraScript; import ghidra.app.decompiler.*; import ghidra.app.decompiler.component.DecompilerUtils;
import ghidra.program.model.address.*; import ghidra.program.model.listing.*; import ghidra.program.model.pcode.*;
import ghidra.program.model.symbol.*; import java.io.*; import java.nio.file.*; import java.security.MessageDigest; import java.util.*;
public class FloatCastSites extends GhidraScript {
  static boolean narrowing(PcodeOp op) {
    return op != null && op.getOpcode() == PcodeOp.FLOAT_FLOAT2FLOAT && op.getOutput() != null
        && op.getOutput().getSize() == 4 && op.getInput(0).getSize() > 4;
  }
  /** a FLOAT2FLOAT op from an x87 register value (10 bytes) to a double (8 bytes) */
  static boolean narrowing80(PcodeOp op) {
    return op != null && op.getOpcode() == PcodeOp.FLOAT_FLOAT2FLOAT && op.getOutput() != null
        && op.getOutput().getSize() == 8 && op.getInput(0).getSize() == 10;
  }
  /** fst / fstp to a memory operand of `bytes` bytes (4: m32, 8: m64) */
  static boolean storeOf(Instruction ins, int bytes) {
    if (ins == null) return false;
    String m = ins.getMnemonicString().toUpperCase();
    if (!m.equals("FST") && !m.equals("FSTP")) return false;
    return bytes == 4 ? m32(ins) : m64(ins);
  }
  static boolean m64(Instruction ins) {
    String r = ins.getDefaultOperandRepresentation(0).toLowerCase();
    return r.contains("double ptr") || r.contains("qword ptr");
  }
  /** the <reload> column: reload / noreload for a store to a stack slot, mem for another address, - when not a store */
  static String reload(Program p, Function f, Instruction i, int bytes) {
    if (!storeOf(i, bytes)) return "-";
    if (!SLOT.matcher(i.getDefaultOperandRepresentation(0)).find()) return "mem";
    return scan(p, f, i, bytes).isEmpty() ? "noreload" : "reload";
  }
  static boolean dwordStore(Instruction ins) {
    if (ins == null) return false;
    String m = ins.getMnemonicString().toUpperCase();
    if (!m.equals("FST") && !m.equals("FSTP")) return false;
    return m32(ins);
  }
  /** a 4-byte memory operand (Ghidra prints x87 m32 operands as `float ptr`) */
  static boolean m32(Instruction ins) {
    String r = ins.getDefaultOperandRepresentation(0).toLowerCase();
    return r.contains("float ptr") || r.contains("dword ptr");
  }
  static String ins(Instruction i) { return i == null ? "-" : i.toString().replace('\t', ' '); }
  static final java.util.regex.Pattern SLOT = java.util.regex.Pattern.compile("\\[(ESP|EBP)(?: ([+-]) (0x[0-9a-f]+))?\\]");
  /** the stack slot an ESP / EBP operand names, comparable across the function: ESP by the stack depth there */
  static String slot(Instruction i, ghidra.app.cmd.function.CallDepthChangeInfo cd) {
    java.util.regex.Matcher m = SLOT.matcher(i.getDefaultOperandRepresentation(0)); if (!m.find()) return null;
    int disp = m.group(3) == null ? 0 : Integer.parseInt(m.group(3).substring(2), 16) * (m.group(2).equals("-") ? -1 : 1);
    if (m.group(1).equals("EBP")) return "ebp" + (disp < 0 ? "-0x" + Integer.toHexString(-disp) : "+0x" + Integer.toHexString(disp));
    int dep = cd.getDepth(i.getAddress()); if (dep == Function.INVALID_STACK_DEPTH_CHANGE) return null;
    int o = dep + disp; return "sp" + (o < 0 ? "-0x" + Integer.toHexString(-o) : "+0x" + Integer.toHexString(o));
  }
  static final Set<String> READS = new HashSet<>(Arrays.asList("FLD", "FADD", "FSUB", "FSUBR", "FMUL", "FDIV", "FDIVR", "FCOM", "FCOMP"));
  static boolean floatOp(int oc) {
    switch (oc) { case PcodeOp.FLOAT_ADD: case PcodeOp.FLOAT_SUB: case PcodeOp.FLOAT_MULT: case PcodeOp.FLOAT_DIV:
      case PcodeOp.FLOAT_LESS: case PcodeOp.FLOAT_LESSEQUAL: case PcodeOp.FLOAT_EQUAL: case PcodeOp.FLOAT_NOTEQUAL: return true;
      default: return false; }
  }
  static final Set<String> INTREADS = new HashSet<>(Arrays.asList("MOV", "PUSH", "AND", "OR", "XOR", "TEST", "CMP", "MOVZX", "MOVSX"));
  /** the readers of the m32 stack slot a store writes, in straight-line code after it: {address, integer reader?}.
   *  ESP is tracked from the store (push / pop / add / sub ESP, direct calls by their callee's purge); the scan stops
   *  at a branch, a return, an indirect call, another float store to the slot, or after 64 instructions. */
  static List<Object[]> scan(Program p, Function f, Instruction st) { return scan(p, f, st, 4); }
  static List<Object[]> scan(Program p, Function f, Instruction st, int bytes) {
    List<Object[]> out = new ArrayList<>();
    java.util.regex.Matcher m0 = SLOT.matcher(st.getDefaultOperandRepresentation(0)); if (!m0.find()) return out;
    String reg = m0.group(1); int disp = m0.group(3) == null ? 0 : Integer.parseInt(m0.group(3).substring(2), 16) * (m0.group(2).equals("-") ? -1 : 1);
    int delta = 0; Instruction q = st;
    for (int g = 0; g < 64; g++) {
      q = q.getNext(); if (q == null || !f.getBody().contains(q.getAddress())) break;
      String m = q.getMnemonicString().toUpperCase();
      for (int k = 0; k < q.getNumOperands(); k++) {
        java.util.regex.Matcher mm = SLOT.matcher(q.getDefaultOperandRepresentation(k)); if (!mm.find() || !mm.group(1).equals(reg)) continue;
        int d = mm.group(3) == null ? 0 : Integer.parseInt(mm.group(3).substring(2), 16) * (mm.group(2).equals("-") ? -1 : 1);
        if (d != disp + (reg.equals("ESP") ? delta : 0)) continue;
        if ((m.equals("FST") || m.equals("FSTP")) && k == 0) return out;          // overwritten by the next float store
        if (READS.contains(m) && (bytes == 4 ? m32(q) : m64(q))) out.add(new Object[] { q.getAddress(), false });
        else if (INTREADS.contains(m) && (k > 0 || !m.equals("MOV"))) out.add(new Object[] { q.getAddress(), true });
      }
      if (m.equals("PUSH")) delta += 4;
      else if (m.equals("POP")) delta -= 4;
      else if ((m.equals("SUB") || m.equals("ADD")) && q.getDefaultOperandRepresentation(0).equals("ESP")) {
        Object[] o = q.getOpObjects(1); if (o.length != 1 || !(o[0] instanceof ghidra.program.model.scalar.Scalar)) break;
        long v = ((ghidra.program.model.scalar.Scalar) o[0]).getSignedValue(); delta += m.equals("SUB") ? (int) v : -(int) v; }
      else if (m.equals("CALL")) {
        Address[] fl = q.getFlows(); if (fl.length != 1) break;                   // indirect: purge unknown
        Function c = p.getFunctionManager().getFunctionAt(fl[0]); if (c == null) break;
        int pg = c.getStackPurgeSize(); if (pg == Function.UNKNOWN_STACK_DEPTH_CHANGE || pg == Function.INVALID_STACK_DEPTH_CHANGE) break;
        delta -= pg; }
      else if (m.startsWith("J") || m.startsWith("RET") || m.startsWith("LOOP")) break;
    }
    return out;
  }
  static String norm(String x) { return x.replaceAll("\\s+", ""); }
  /** the rows of one decompiled function (r must be the result whose getC() the .c file holds) */
  public static String sites(Program p, Function f, DecompileResults r, String e, File dump, ghidra.util.task.TaskMonitor mon) throws Exception {
    StringBuilder sb = new StringBuilder();
      byte[] tb = (r.getDecompiledFunction().getC() + "\n").getBytes("UTF-8");
      StringBuilder hex = new StringBuilder(); for (byte b : MessageDigest.getInstance("SHA-256").digest(tb)) hex.append(String.format("%02x", b));
      sb.append("text\t").append(e).append('\t').append(hex).append('\n'); 
      Set<Address> printedAt = new HashSet<>();
      StringBuilder dl = new StringBuilder();
      // file line of a ClangLine: its number plus the delta that makes the most lines' token text equal the file's line
      String[] tl = (r.getDecompiledFunction().getC() + "\n").split("\n", -1);
      List<ClangLine> lines = DecompilerUtils.toLines(r.getCCodeMarkup());
      int delta = 0, best = -1;
      for (int dt = -2; dt <= 2; dt++) { int hits = 0;
        for (ClangLine cl : lines) { int ix = cl.getLineNumber() + dt - 1; if (ix < 0 || ix >= tl.length) continue;
          StringBuilder lt = new StringBuilder(); for (ClangToken ct : cl.getAllTokens()) lt.append(ct.getText());
          String a1 = norm(lt.toString()); if (!a1.isEmpty() && a1.equals(norm(tl[ix]))) hits++; }
        if (hits > best) { best = hits; delta = dt; } }
      sb.append("lines\t").append(e).append('\t').append(delta).append('\t').append(best).append('/').append(lines.size()).append('\n');
      for (ClangLine cl : lines) {
        List<PcodeOp> seen = new ArrayList<>(); List<String> txt = new ArrayList<>();
        List<PcodeOp> seen80 = new ArrayList<>(); List<String> txt80 = new ArrayList<>();
        for (ClangToken ct : cl.getAllTokens()) {
          PcodeOp op = ct.getPcodeOp();
          if (dump != null) dl.append(cl.getLineNumber() + delta).append('\t').append(ct.getClass().getSimpleName()).append('\t')
              .append(ct.getText()).append('\t').append(op == null ? "-" : op.getMnemonic() + "@" + op.getSeqnum().getTarget()
              + (narrowing(op) ? " NARROW" : "")).append('\n');
          if (narrowing80(op)) {
            int k = -1; for (int q = 0; q < seen80.size(); q++) if (seen80.get(q) == op) k = q;
            if (k < 0) { seen80.add(op); txt80.add(ct.getText().trim()); } else txt80.set(k, txt80.get(k) + " " + ct.getText().trim());
            continue; }
          if (!narrowing(op)) continue;
          int k = -1; for (int q = 0; q < seen.size(); q++) if (seen.get(q) == op) k = q;
          if (k < 0) { seen.add(op); txt.add(ct.getText().trim()); }
          else txt.set(k, txt.get(k) + " " + ct.getText().trim());
        }
        for (int q = 0; q < seen.size(); q++) { PcodeOp op = seen.get(q); Address at = op.getSeqnum().getTarget();
          Instruction i = p.getListing().getInstructionAt(at); boolean ok = dwordStore(i); printedAt.add(at);
          
          sb.append("cast\t").append(e).append('\t').append(cl.getLineNumber() + delta).append('\t').append(q).append('\t').append(at)
            .append('\t').append(ins(i)).append('\t').append(ok ? "ok" : "FAIL").append('\t').append(txt.get(q))
            .append('\t').append(reload(p, f, i, 4)).append('\n'); }
        for (int q = 0; q < seen80.size(); q++) { PcodeOp op = seen80.get(q); Address at = op.getSeqnum().getTarget();
          Instruction i = p.getListing().getInstructionAt(at); boolean ok = storeOf(i, 8);
          sb.append("cast80\t").append(e).append('\t').append(cl.getLineNumber() + delta).append('\t').append(q).append('\t').append(at)
            .append('\t').append(ins(i)).append('\t').append(ok ? "ok" : "FAIL").append('\t').append(txt80.get(q))
            .append('\t').append(reload(p, f, i, 8)).append('\n'); }
      }
      if (dump != null) Files.write(new File(dump, e + ".tok").toPath(), dl.toString().getBytes("UTF-8"));
      if (dump != null) { StringBuilder ob = new StringBuilder();
        for (Iterator<PcodeOpAST> oi = r.getHighFunction().getPcodeOps(); oi.hasNext();) { PcodeOpAST op = oi.next();
          ob.append(op.getSeqnum().getTarget()).append('\t').append(op.toString()).append('\n'); }
        Files.write(new File(dump, e + ".ops").toPath(), ob.toString().getBytes("UTF-8")); }
      // inverse: dword stores to stack slots that a dword load of the same function reads back
      HighFunction hf = r.getHighFunction();
      ghidra.app.cmd.function.CallDepthChangeInfo cd = new ghidra.app.cmd.function.CallDepthChangeInfo(f, mon);
      Map<String, List<Address>> loads = new HashMap<>(); List<Instruction> stores = new ArrayList<>();
      for (Instruction i : p.getListing().getInstructions(f.getBody(), true)) {
        String m = i.getMnemonicString().toUpperCase();
        boolean st = m.equals("FST") || m.equals("FSTP"), rd = READS.contains(m);   // every x87 reader of an m32 operand
        if (!st && !rd) continue;
        if (!m32(i)) continue;
        String so = slot(i, cd); if (so == null) continue;
        if (rd) loads.computeIfAbsent(so, z -> new ArrayList<>()).add(i.getAddress()); else stores.add(i);
      }
      // reloads of a store: dword loads of the slot after it in address order, up to the next store to the slot
      Map<String, List<Address>> storesAt = new HashMap<>();
      for (Instruction i : stores) storesAt.computeIfAbsent(slot(i, cd), z -> new ArrayList<>()).add(i.getAddress());
      for (Instruction i : stores) { String so = slot(i, cd); List<Address> all = loads.getOrDefault(so, List.of());
        Address next = null; for (Address x : storesAt.get(so)) if (x.compareTo(i.getAddress()) > 0 && (next == null || x.compareTo(next) < 0)) next = x;
        List<Address> ld = new ArrayList<>();
        for (Address x : all) if (x.compareTo(i.getAddress()) > 0 && (next == null || x.compareTo(next) < 0)) ld.add(x);
        // (a2m 2026-12-06) plus a forward scan that tracks ESP itself (Ghidra's depth is invalid after calls with an
        // unknown purge) and counts integer readers of the slot too (mov / push / and / or / xor / test / cmp: e.g. an
        // ABS done with an integer AND on the slot, then read back): one site was missed without it
        boolean intRead = false;
        for (Object[] rr : scan(p, f, i)) { Address x = (Address) rr[0]; if (!ld.contains(x)) ld.add(x); if ((Boolean) rr[1]) intRead = true; }
        if (ld.isEmpty()) continue;
        // what the decompile reads at each reload: var:<name> (a named 4-byte variable: c2rs rounds it only if it is
        // memory or listed in --f32vars), expr (an unnamed 4-byte float value: c2rs keeps it unrounded, a gap when
        // its producer is inexact), int (the value re-derived from the integer: exact below 2^24), cast (a printed
        // narrowing op at the store), intread (an integer instruction reads the slot back), f32op (the reader is a float operation the decompile does at 4 bytes: its value
        // is modelled at float precision, which c2rs computes in f64 - a gap when the stored value was inexact), ?
        TreeSet<String> rd = new TreeSet<>();
        if (printedAt.contains(i.getAddress())) rd.add("cast");
        if (intRead) rd.add("intread");
        for (Address x : ld) { String k = "?";
          for (Iterator<PcodeOpAST> it = hf.getPcodeOps(x); it.hasNext();) { PcodeOp op = it.next();
            if (op.getOpcode() == PcodeOp.FLOAT_FLOAT2FLOAT && op.getInput(0).getSize() == 4 && op.getOutput().getSize() > 4) {
              HighVariable h = op.getInput(0).getHigh();
              k = (h == null || h instanceof HighOther || h.getName() == null) ? "expr" : "var:" + h.getName(); }
            else if (op.getOpcode() == PcodeOp.FLOAT_INT2FLOAT && op.getOutput().getSize() > 4 && k.equals("?")) k = "int";
            else if (floatOp(op.getOpcode()) && op.getInput(0).getSize() == 4 && k.equals("?")) k = "f32op"; }
          rd.add(k); }
        String st = String.join(",", rd);
        // the x87 instruction before the store (what produced ST0, in straight-line code): fild word / fld dword are
        // exact in f32, fild dword only below 2^24, arithmetic is a real rounding the decompile must keep
        String prev = "-"; Instruction q = i;
        for (int g = 0; g < 8; g++) { q = p.getListing().getInstructionBefore(q.getAddress());
          if (q == null || !f.getBody().contains(q.getAddress())) break;
          if (q.getMnemonicString().toUpperCase().startsWith("F") && !q.getMnemonicString().equalsIgnoreCase("FXCH")) { prev = ins(q); break; } }
        // the store side: the 4-byte value the decompile holds for what is stored, from the ops at the store and at the
        // producing x87 instruction: int (INT2FLOAT to 4 bytes: exact for 16-bit sources and below 2^24), copy (a
        // 4-byte load / copy: exact), var:<name> (float arithmetic into a named variable: c2rs keeps it in f64 unless
        // --f32vars lists it), expr (float arithmetic into an unnamed value), - (no 4-byte producer found)
        // (ranked: float arithmetic > int conversion > load / copy; a load at an arithmetic producer is its operand)
        String sv = "-"; int rank = 0;
        for (Address x : new Address[] { i.getAddress(), q == null ? null : q.getAddress() }) { if (x == null) continue;
          for (Iterator<PcodeOpAST> it = hf.getPcodeOps(x); it.hasNext();) { PcodeOp op = it.next();
            Varnode out = op.getOutput(); if (out == null || out.getSize() != 4) continue;
            int oc = op.getOpcode(); HighVariable h = out.getHigh();
            boolean named = h != null && !(h instanceof HighOther) && h.getName() != null;
            if ((floatOp(oc) || oc == PcodeOp.FLOAT_NEG || oc == PcodeOp.FLOAT_ABS || oc == PcodeOp.FLOAT_SQRT || narrowing(op)) && rank < 3) {
              sv = named ? "var:" + h.getName() : "expr"; rank = 3; }
            else if (oc == PcodeOp.FLOAT_INT2FLOAT && rank < 2) { sv = "int"; rank = 2; }
            else if ((oc == PcodeOp.LOAD || oc == PcodeOp.COPY) && rank < 1) { sv = "copy"; rank = 1; } } }
        st = sv + "\t" + st + "\t" + prev;
        StringBuilder la = new StringBuilder(); for (Address x : ld) la.append(la.length() > 0 ? "," : "").append(x);
        
        sb.append("spill\t").append(e).append('\t').append(i.getAddress()).append('\t').append(ins(i)).append('\t').append(so)
          .append('\t').append(la).append('\t').append(st).append('\n'); }
    return sb.toString();
  }
  public void run() throws Exception {
    String[] a = getScriptArgs();
    File dump = a.length > 2 ? new File(a[2]) : null; if (dump != null) dump.mkdirs();
    DecompileOptions o = new DecompileOptions(); o.setMaxPayloadMBytes(64);
    DecompInterface d = new DecompInterface(); d.setOptions(o); d.openProgram(currentProgram);
    StringBuilder sb = new StringBuilder();
    for (String l : Files.readAllLines(Paths.get(a[0]))) { l = l.trim(); if (l.isEmpty() || l.startsWith("#")) continue;
      String e = l.split("\\s+")[0];
      Function f = getFunctionAt(toAddr(Long.parseLong(e, 16))); if (f == null) { sb.append("nofunction\t" + e + "\n"); continue; }
      DecompileResults r = d.decompileFunction(f, 120, monitor); if (!r.decompileCompleted()) { sb.append("failed\t" + e + "\n"); continue; }
      sb.append(sites(currentProgram, f, r, e, dump, monitor));
    }
    d.dispose();
    Files.write(Paths.get(a[1]), sb.toString().getBytes("UTF-8"));
    String all = sb.toString();
    println("FloatCastSites: " + all.split("\ntext\t", -1).length + " texts, " + (all.split("\tok\t", -1).length - 1) + " ok, "
        + (all.split("\tFAIL\t", -1).length - 1) + " FAIL, " + (all.split("\nspill\t", -1).length - 1) + " reloaded stack stores");
  }
}
