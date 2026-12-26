// args: <functions file (one entry hex per line)> <out com_calls.tsv> <out fn_params.tsv> [<out exceptions.txt, LOCAL>
//   [<glslots.tsv> <gl_protos.txt> <out gl_calls.tsv>]]
// GL : every CALL dword ptr [slot] through a GL entry-point slot: gl_calls.tsv rows (function, call,
// slot, GL name, dwords pushed, dwords of the prototype (double = 2), status, flags); ok when both agree, as for COM.
// Read-only survey of COM (vtable) call sites. Ghidra types every
// `CALL dword ptr [reg + off]` as cdecl, but DirectSound / DirectInput methods are stdcall and pop `this` + args, so the
// decompile loses arguments and shifts every later stack read. For each such site in the listed functions this writes
// one row: function, call address, vtable offset, dwords pushed since the previous call (pushes minus pops), the
// candidate methods with that argument count at that slot (IDirectSound, IDirectSoundBuffer, IDirectInputA,
// IDirectInputDevice2A, `this` included), and flags. A row is `ok` only when the push count agrees with at least one
// candidate and the pushes form one linear sequence (no jump target between the first push and the call, no other
// write to ESP). Everything else is an exception for a hand decision from the asm; ApplyComCalls.java applies `ok`
// rows only. fn_params.tsv: per listed function its Ghidra parameter count, its RET n, and per caller call site the
// dwords pushed and the bytes the caller cleans up after it (ADD ESP, n). Addresses and API names only (no game code).
// Aborts unless the program is the EU bblit2.exe. reGranwich.
//@category reGranwich
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.address.*;
import ghidra.program.model.lang.Register;
import ghidra.program.model.scalar.Scalar;
import ghidra.program.model.symbol.*;
import java.nio.file.*;
import java.util.*;

public class ComCallSurvey extends GhidraScript {
  static final String EU_SHA256 = "63483ea5205b8982e384e0b1863624cb8df4fce1601d0cd74393e5b69ecf78c1";
  // vtable offset -> "Interface::Method/argc" (argc counts `this`)
  static final Map<Integer, List<String>> M = new HashMap<>();
  static void m(String itf, int off, String name, int argc) {
    M.computeIfAbsent(off, k -> new ArrayList<>()).add(itf + "::" + name + "/" + argc);
  }
  static {
    for (String itf : new String[] {"IDirectSound", "IDirectSoundBuffer", "IDirectInputA", "IDirectInputDevice2A"}) {
      m(itf, 0x00, "QueryInterface", 3); m(itf, 0x04, "AddRef", 1); m(itf, 0x08, "Release", 1);
    }
    m("IDirectSound", 0x0c, "CreateSoundBuffer", 4); m("IDirectSound", 0x10, "GetCaps", 2);
    m("IDirectSound", 0x14, "DuplicateSoundBuffer", 3); m("IDirectSound", 0x18, "SetCooperativeLevel", 3);
    m("IDirectSound", 0x1c, "Compact", 1); m("IDirectSound", 0x20, "GetSpeakerConfig", 2);
    m("IDirectSound", 0x24, "SetSpeakerConfig", 2); m("IDirectSound", 0x28, "Initialize", 2);
    String b = "IDirectSoundBuffer";
    m(b, 0x0c, "GetCaps", 2); m(b, 0x10, "GetCurrentPosition", 3); m(b, 0x14, "GetFormat", 4);
    m(b, 0x18, "GetVolume", 2); m(b, 0x1c, "GetPan", 2); m(b, 0x20, "GetFrequency", 2); m(b, 0x24, "GetStatus", 2);
    m(b, 0x28, "Initialize", 3); m(b, 0x2c, "Lock", 8); m(b, 0x30, "Play", 4); m(b, 0x34, "SetCurrentPosition", 2);
    m(b, 0x38, "SetFormat", 2); m(b, 0x3c, "SetVolume", 2); m(b, 0x40, "SetPan", 2); m(b, 0x44, "SetFrequency", 2);
    m(b, 0x48, "Stop", 1); m(b, 0x4c, "Unlock", 5); m(b, 0x50, "Restore", 1);
    m("IDirectInputA", 0x0c, "CreateDevice", 4); m("IDirectInputA", 0x10, "EnumDevices", 5);
    m("IDirectInputA", 0x14, "GetDeviceStatus", 2); m("IDirectInputA", 0x18, "RunControlPanel", 3);
    m("IDirectInputA", 0x1c, "Initialize", 3);
    String d = "IDirectInputDevice2A";
    m(d, 0x0c, "GetCapabilities", 2); m(d, 0x10, "EnumObjects", 4); m(d, 0x14, "GetProperty", 3);
    m(d, 0x18, "SetProperty", 3); m(d, 0x1c, "Acquire", 1); m(d, 0x20, "Unacquire", 1); m(d, 0x24, "GetDeviceState", 3);
    m(d, 0x28, "GetDeviceData", 5); m(d, 0x2c, "SetDataFormat", 2); m(d, 0x30, "SetEventNotification", 2);
    m(d, 0x34, "SetCooperativeLevel", 3); m(d, 0x38, "GetObjectInfo", 4); m(d, 0x3c, "GetDeviceInfo", 2);
    m(d, 0x40, "RunControlPanel", 3); m(d, 0x44, "Initialize", 4); m(d, 0x48, "CreateEffect", 5);
    m(d, 0x4c, "EnumEffects", 4); m(d, 0x50, "GetEffectInfo", 3); m(d, 0x54, "GetForceFeedbackState", 2);
    m(d, 0x58, "SendForceFeedbackCommand", 2); m(d, 0x5c, "EnumCreatedEffectObjects", 4); m(d, 0x60, "Escape", 2);
    m(d, 0x64, "Poll", 1); m(d, 0x68, "SendDeviceData", 5);
  }

  boolean isEsp(Object o) { return o instanceof Register && ((Register) o).getName().equalsIgnoreCase("ESP"); }

  /** `CALL dword ptr [reg + off]` (register base, no absolute address): the vtable offset, else -1. */
  int vtableOffset(Instruction in) {
    if (!in.getFlowType().isCall() || in.getNumOperands() != 1) return -1;
    if (in.getFlowType().isComputed() == false) return -1;
    Object[] o = in.getOpObjects(0);
    Register base = null; long off = 0; int regs = 0;
    for (Object x : o) {
      if (x instanceof Register) { base = (Register) x; regs++; }
      else if (x instanceof Scalar) off = ((Scalar) x).getSignedValue();
    }
    if (regs != 1 || base == null || isEsp(base)) return -1;
    if (!in.toString().contains("[")) return -1;
    return (int) off;
  }

  /** `CALL dword ptr [abs]` (absolute memory operand, no register): the slot address, else -1. */
  long glSlot(Instruction in) {
    if (!in.getFlowType().isCall() || in.getNumOperands() != 1) return -1;
    if (!in.toString().contains("[")) return -1;
    long addr = -1;
    for (Object x : in.getOpObjects(0)) { if (x instanceof Register) return -1; if (x instanceof Address) addr = ((Address) x).getOffset(); if (x instanceof Scalar) addr = ((Scalar) x).getUnsignedValue(); }
    return addr;
  }

  /** Is `a` the target of a jump (not only a fall-through)? */
  boolean isJoin(Address a) {
    for (Reference r : getReferencesTo(a)) if (r.getReferenceType().isJump() || r.getReferenceType().isConditional()) return true;
    return false;
  }

  /** Walks back from a call: {dwords pushed, flags} up to the previous call or the function start. */
  /** Walks back from a call to the previous call (or the function start) along the fall-through listing order:
   *  {dwords pushed after the last barrier, flags}. A barrier is a jump/return instruction or a jump target. Pushes
   *  before a barrier (pushed on the fall-through path, possibly not on the others) flag the site `pushes_across_`;
   *  barriers with no pushes before them are fine (the balance check after applying covers the other paths).
   *  `ADD/SUB ESP` directly after a call is that call's cleanup, the end of the walk. */
  /** The function's prologue: addresses of its entry `SUB ESP, n` and of the first k pushes of EBX/ESI/EDI/EBP from
   *  the entry (k = the pops of those registers right before its RET), when no call, jump or jump target comes first. */
  Set<Address> prologue(Function fn) {
    Set<Address> s = new HashSet<>();
    int k = 0;
    InstructionIterator it = currentProgram.getListing().getInstructions(fn.getBody(), true);
    while (it.hasNext()) {
      Instruction in = it.next();
      if (!in.getMnemonicString().toUpperCase().startsWith("RET")) continue;
      int pops = 0; Instruction p = in.getPrevious();
      while (p != null) {
        String mn = p.getMnemonicString().toUpperCase();
        if (mn.equals("POP") && saved(p)) { pops++; p = p.getPrevious(); }
        else if ((mn.equals("ADD") || mn.equals("MOV") || mn.equals("XOR")) && pops == 0 || mn.equals("ADD") && p.getOpObjects(0).length > 0 && isEsp(p.getOpObjects(0)[0])) { p = p.getPrevious(); }
        else break;
      }
      k = Math.max(k, pops);
    }
    Instruction in = getInstructionAt(fn.getEntryPoint());
    int seen = 0;
    while (in != null && fn.getBody().contains(in.getAddress())) {
      if (in.getFlowType().isCall() || in.getFlowType().isJump() || in.getFlowType().isTerminal()) break;
      if (!in.getAddress().equals(fn.getEntryPoint()) && isJoin(in.getAddress())) break;
      String mn = in.getMnemonicString().toUpperCase();
      if (mn.equals("PUSH") && saved(in) && seen < k) { s.add(in.getAddress()); seen++; }
      else if (mn.equals("SUB") && in.getOpObjects(0).length > 0 && isEsp(in.getOpObjects(0)[0])) s.add(in.getAddress());
      in = in.getNext();
    }
    return s;
  }
  boolean saved(Instruction in) {
    Object[] o = in.getOpObjects(0);
    if (o.length != 1 || !(o[0] instanceof Register)) return false;
    String r = ((Register) o[0]).getName().toUpperCase();
    return r.equals("EBX") || r.equals("ESI") || r.equals("EDI") || r.equals("EBP");
  }

  Object[] pushesBefore(Instruction call, Function fn) {
    Set<Address> pro = prologue(fn);
    int push = 0, before = 0; boolean barrier = false; String barrierAt = null; List<String> flags = new ArrayList<>();
    if (isJoin(call.getAddress())) { barrier = true; barrierAt = call.getAddress().toString(); }
    Instruction in = call.getPrevious();
    while (in != null && fn.getBody().contains(in.getAddress())) {
      String mn = in.getMnemonicString().toUpperCase();
      if (in.getFlowType().isCall()) break;
      if (pro.contains(in.getAddress())) { in = in.getPrevious(); continue; }
      Instruction prev = in.getPrevious();
      boolean cleanup = (mn.equals("ADD") || mn.equals("SUB")) && prev != null && prev.getFlowType().isCall()
          && in.getNumOperands() > 0 && in.getOpObjects(0).length > 0 && isEsp(in.getOpObjects(0)[0]);
      if (cleanup) break;
      if (in.getFlowType().isJump() || in.getFlowType().isTerminal()) {
        if (!barrier) { barrier = true; barrierAt = in.getAddress().toString(); }
        if (in.getFlowType().isTerminal() || !in.getFlowType().isConditional()) break;   // nothing falls through it
      } else if (mn.equals("PUSH")) { if (barrier) before++; else push++; }
      else if (mn.equals("POP")) { if (barrier) before--; else push--; }
      else if (mn.startsWith("PUSHA") || mn.startsWith("POPA") || mn.startsWith("PUSHF") || mn.startsWith("POPF")) flags.add("pushad_" + in.getAddress());
      else {
        for (Object x : in.getResultObjects()) if (isEsp(x)) flags.add("esp_write_" + in.getAddress());
      }
      if (isJoin(in.getAddress()) && !barrier) { barrier = true; barrierAt = in.getAddress().toString(); }
      in = in.getPrevious();
    }
    if (before != 0) flags.add("pushes_across_" + barrierAt + "_" + before);
    return new Object[] {push, flags};
  }

  /** Bytes cleaned up right after a call (ADD ESP, n as the next instruction, or n pops into scratch registers). */
  int cleanupAfter(Instruction call) {
    Instruction n = call.getNext();
    if (n == null) return -1;
    String mn = n.getMnemonicString().toUpperCase();
    if (mn.equals("ADD") && isEsp(n.getOpObjects(0).length > 0 ? n.getOpObjects(0)[0] : null)) {
      for (Object x : n.getOpObjects(1)) if (x instanceof Scalar) return (int) ((Scalar) x).getUnsignedValue();
    }
    int pops = 0;
    while (n != null && n.getMnemonicString().equalsIgnoreCase("POP") && pops < 3) { pops++; n = n.getNext(); }
    return pops > 0 ? -2 - pops : 0;   // -2-k: k pops (cleanup unclear, reviewed by hand)
  }

  public void run() throws Exception {
    String sha = currentProgram.getExecutableSHA256();
    if (sha == null || !sha.equalsIgnoreCase(EU_SHA256)) throw new RuntimeException("not the EU bblit2.exe: " + sha);
    String[] a = getScriptArgs();
    List<String> fns = new ArrayList<>();
    for (String l : Files.readAllLines(Paths.get(a[0]))) { l = l.trim(); if (!l.isEmpty() && !l.startsWith("#")) fns.add(l); }
    StringBuilder out = new StringBuilder("# function\tcall\tvtable_off\tpushed\tcandidates\tstatus\tflags\n");
    StringBuilder par = new StringBuilder("# function\tghidra_params\tret_n\tcaller_site\tpushed\tcleanup\n");
    int ok = 0, exc = 0, gok = 0, gexc = 0;
    Map<Long, String> glName = new HashMap<>(); Map<String, Integer> glDw = new HashMap<>();
    StringBuilder gl = new StringBuilder("# function\tcall\tslot\tname\tpushed\tproto_dwords\tstatus\tflags\n");
    if (a.length > 6) {
      for (String l : Files.readAllLines(Paths.get(a[5]))) { l = l.trim(); if (l.isEmpty() || l.startsWith("#")) continue;
        String[] f = l.split("\\s+"); int dw = 0; for (int i = 2; i < f.length; i++) dw += f[i].equals("double") ? 2 : 1; glDw.put(f[0], dw); }
      for (String l : Files.readAllLines(Paths.get(a[4]))) { String[] f = l.split("\t"); if (f.length < 2 || f[0].equals("slot")) continue;
        glName.put(Long.parseLong(f[0], 16), f[1]); }
    }
    StringBuilder ctx = new StringBuilder();   // (asm text; the output stays on the player's machine): exception sites with their instructions
    for (String f : fns) {
      Function fn = getFunctionAt(toAddr(Long.parseLong(f, 16)));
      if (fn == null) throw new RuntimeException("no function at " + f);
      InstructionIterator it = currentProgram.getListing().getInstructions(fn.getBody(), true);
      int retn = -1;
      while (it.hasNext()) {
        Instruction in = it.next();
        if (in.getFlowType().isTerminal() && in.getMnemonicString().toUpperCase().startsWith("RET")) {
          int r = 0;
          if (in.getNumOperands() == 1) for (Object x : in.getOpObjects(0)) if (x instanceof Scalar) r = (int) ((Scalar) x).getUnsignedValue();
          retn = Math.max(retn, r);
        }
        long slot = glSlot(in);
        if (slot >= 0 && glName.containsKey(slot)) {
          String nm = glName.get(slot); Integer dw = glDw.get(nm);
          Object[] pb = pushesBefore(in, fn); int pushed = (Integer) pb[0];
          @SuppressWarnings("unchecked") List<String> flags = (List<String>) pb[1];
          boolean good = dw != null && dw == pushed && flags.isEmpty();
          if (good) gok++; else gexc++;
          gl.append(f).append('\t').append(in.getAddress()).append('\t').append(String.format("%08x", slot)).append('\t').append(nm)
            .append('\t').append(pushed).append('\t').append(dw == null ? "-" : dw.toString()).append('\t').append(good ? "ok" : "exception")
            .append('\t').append(flags.isEmpty() ? "-" : String.join(",", flags)).append('\n');
          if (!good && a.length > 3) {
            List<String> w = new ArrayList<>(); Instruction p = in;
            for (int i = 0; i < 14 && p != null && fn.getBody().contains(p.getAddress()); i++) { w.add(0, "  " + p.getAddress() + (isJoin(p.getAddress()) ? " *" : "  ") + p); p = p.getPrevious(); }
            ctx.append(f).append(' ').append(in.getAddress()).append(" GL ").append(nm).append(" pushed ").append(pushed).append(" proto ").append(dw).append(' ').append(flags).append('\n');
            for (String s : w) ctx.append(s).append('\n');
          }
          continue;
        }
        int off = vtableOffset(in);
        if (off < 0) continue;
        Object[] pb = pushesBefore(in, fn);
        int pushed = (Integer) pb[0];
        @SuppressWarnings("unchecked") List<String> flags = (List<String>) pb[1];
        List<String> cand = new ArrayList<>();
        for (String c : M.getOrDefault(off, Collections.emptyList()))
          if (Integer.parseInt(c.substring(c.lastIndexOf('/') + 1)) == pushed) cand.add(c);
        boolean good = !cand.isEmpty() && flags.isEmpty();
        if (good) ok++; else exc++;
        if (!good && a.length > 3) {
          List<String> w = new ArrayList<>(); Instruction p = in;
          for (int i = 0; i < 14 && p != null && fn.getBody().contains(p.getAddress()); i++) { w.add(0, "  " + p.getAddress() + (isJoin(p.getAddress()) ? " *" : "  ") + p); p = p.getPrevious(); }
          Instruction nx = in.getNext(); if (nx != null) w.add("  " + nx.getAddress() + "   " + nx);
          ctx.append(f).append(' ').append(in.getAddress()).append(" off ").append(String.format("0x%x", off)).append(" pushed ").append(pushed).append(' ').append(flags).append('\n');
          for (String s : w) ctx.append(s).append('\n');
        }
        out.append(f).append('\t').append(in.getAddress()).append('\t').append(String.format("0x%x", off)).append('\t')
           .append(pushed).append('\t').append(cand.isEmpty() ? "-" : String.join(",", cand)).append('\t')
           .append(good ? "ok" : "exception").append('\t').append(flags.isEmpty() ? "-" : String.join(",", flags)).append('\n');
      }
      // own parameters: callers' pushes and cleanup
      boolean any = false;
      for (Reference r : getReferencesTo(fn.getEntryPoint())) {
        if (!r.getReferenceType().isCall()) continue;
        Instruction c = getInstructionAt(r.getFromAddress());
        Function cf = getFunctionContaining(r.getFromAddress());
        if (c == null || cf == null) continue;
        Object[] pb = pushesBefore(c, cf);
        par.append(f).append('\t').append(fn.getParameterCount()).append('\t').append(retn).append('\t')
           .append(r.getFromAddress()).append('\t').append(pb[0]).append('\t').append(cleanupAfter(c)).append('\n');
        any = true;
      }
      if (!any) par.append(f).append('\t').append(fn.getParameterCount()).append('\t').append(retn).append("\t-\t-\t-\n");
    }
    Files.write(Paths.get(a[1]), out.toString().getBytes());
    Files.write(Paths.get(a[2]), par.toString().getBytes());
    if (a.length > 3) Files.write(Paths.get(a[3]), ctx.toString().getBytes());
    if (a.length > 6) { Files.write(Paths.get(a[6]), gl.toString().getBytes()); println("ComCallSurvey: GL " + gok + " ok, " + gexc + " exceptions"); }
    println("ComCallSurvey: " + ok + " ok, " + exc + " exceptions over " + fns.size() + " functions");
  }
}
