package com.hackclub.hindsight;

import com.intellij.openapi.Disposable;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.application.ApplicationNamesInfo;
import com.intellij.openapi.application.PathManager;
import com.intellij.openapi.command.CommandProcessor;
import com.intellij.openapi.editor.Document;
import com.intellij.openapi.editor.event.DocumentEvent;
import com.intellij.openapi.editor.event.DocumentListener;
import com.intellij.openapi.fileEditor.FileDocumentManager;
import com.intellij.openapi.util.Disposer;
import com.intellij.openapi.vfs.VirtualFile;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * Tells the Hindsight daemon about each change to a file open in the editor, over the Language
 * Server Protocol. The daemon decides what counts as typing and keeps only counts.
 *
 * <p>What one command changed goes out as one message. A completion or commenting out ten lines
 * is several small changes to the IDE, and each on its own would look like a key.
 *
 * <p>The IDE calls this from its UI thread, and newer ones also change documents from others.
 */
public final class Hindsight implements Disposable {
  /** Ends the writer: what's queued before it is still sent. */
  private static final String END = "";

  /** Before a daemon that stopped is started again. */
  private static final long RETRY_NANOS = TimeUnit.MINUTES.toNanos(1);

  private final Map<Document, OpenFile> files = new HashMap<>();
  private LinkedBlockingQueue<String> messages = new LinkedBlockingQueue<>();
  private Thread writer;
  private long started;

  static Hindsight get() {
    return ApplicationManager.getApplication().getService(Hindsight.class);
  }

  /** One file in at least one editor. */
  private final class OpenFile implements DocumentListener, Disposable {
    /** Changes when you rename the file or save it under another name. */
    String path;

    String uri;
    int editors = 1;

    /** What the command in progress changed so far, as JSON. */
    final List<String> changes = new ArrayList<>();

    /** While the IDE reads the file from disk again: nobody typed that. */
    boolean reloading;

    OpenFile(String path) {
      moveTo(path);
    }

    void moveTo(String path) {
      this.path = path;
      this.uri = Path.of(path).toUri().toASCIIString();
    }

    /** Its listener goes with it. */
    @Override
    public void dispose() {}

    /** Before, because the range is where the text was. */
    @Override
    public void beforeDocumentChange(DocumentEvent e) {
      synchronized (Hindsight.this) {
        if (reloading) return;
        Document d = e.getDocument();
        start();
        followMove(this, d);
        changes.add(
            "{\"range\":{\"start\":" + position(d, e.getOffset())
                + ",\"end\":" + position(d, e.getOffset() + e.getOldLength()) + "},"
                + "\"text\":" + quote(e.getNewFragment()) + "}");
        CommandProcessor commands = CommandProcessor.getInstance();
        if (commands.getCurrentCommand() == null && !commands.isUndoTransparentActionInProgress()) {
          sendChanges(this);
        }
      }
    }
  }

  /** The command is over: send what it changed. */
  synchronized void sendChanges() {
    for (OpenFile open : files.values()) sendChanges(open);
  }

  private void sendChanges(OpenFile open) {
    if (open.changes.isEmpty()) return;
    String changes = String.join(",", open.changes);
    open.changes.clear();
    send(
        "textDocument/didChange",
        "{\"textDocument\":{\"uri\":" + quote(open.uri) + ",\"version\":0},\"contentChanges\":["
            + changes + "]}");
  }

  /** A file with a new path is a new file to the daemon. */
  private void followMove(OpenFile open, Document document) {
    VirtualFile file = FileDocumentManager.getInstance().getFile(document);
    if (file == null || file.getPath().equals(open.path)) return;
    sendChanges(open);
    send("textDocument/didClose", textDocument(open));
    open.moveTo(file.getPath());
    didOpen(open, document);
  }

  synchronized void editorOpened(Document document) {
    OpenFile open = files.get(document);
    if (open != null) {
      open.editors++;
      return;
    }
    VirtualFile file = FileDocumentManager.getInstance().getFile(document);
    // Consoles, diffs and the commit message have a document too, but no file on disk.
    if (file == null || !file.isInLocalFileSystem() || file.getPath().contains("/.git/")) return;
    start();
    open = new OpenFile(file.getPath());
    files.put(document, open);
    Disposer.register(this, open);
    document.addDocumentListener(open, open);
    didOpen(open, document);
  }

  synchronized void editorClosed(Document document) {
    OpenFile open = files.get(document);
    if (open == null || --open.editors > 0) return;
    sendChanges(open);
    files.remove(document);
    Disposer.dispose(open);
    send("textDocument/didClose", textDocument(open));
  }

  synchronized void saving(Document document) {
    OpenFile open = files.get(document);
    if (open == null) return;
    sendChanges(open);
    followMove(open, document);
    send("textDocument/didSave", textDocument(open));
  }

  synchronized void reloading(Document document) {
    OpenFile open = files.get(document);
    if (open == null) return;
    sendChanges(open);
    open.reloading = true;
    send("textDocument/didClose", textDocument(open));
  }

  synchronized void reloaded(Document document) {
    OpenFile open = files.get(document);
    if (open == null || !open.reloading) return;
    open.reloading = false;
    didOpen(open, document);
  }

  private void didOpen(OpenFile open, Document document) {
    send(
        "textDocument/didOpen",
        "{\"textDocument\":{\"uri\":" + quote(open.uri)
            + ",\"languageId\":\"\",\"version\":0,\"text\":"
            + quote(document.getImmutableCharSequence()) + "}}");
  }

  private static String textDocument(OpenFile open) {
    return "{\"textDocument\":{\"uri\":" + quote(open.uri) + "}}";
  }

  private static String position(Document d, int offset) {
    int line = d.getTextLength() == 0 ? 0 : d.getLineNumber(offset);
    int start = d.getTextLength() == 0 ? 0 : d.getLineStartOffset(line);
    return "{\"line\":" + line + ",\"character\":" + (offset - start) + "}";
  }

  private boolean running() {
    return writer != null && writer.isAlive();
  }

  /**
   * Start the daemon if it isn't running, and tell it about every file as it is now. One that
   * stopped is started again after a minute.
   */
  private void start() {
    if (running() || (writer != null && System.nanoTime() - started < RETRY_NANOS)) return;
    started = System.nanoTime();
    LinkedBlockingQueue<String> queue = new LinkedBlockingQueue<>();
    messages = queue;
    writer = new Thread(() -> write(queue), "Hindsight");
    writer.setDaemon(true);
    writer.start();
    files.forEach(
        (document, open) -> {
          open.changes.clear();
          if (!open.reloading) didOpen(open, document);
        });
  }

  /** Nothing is kept for a daemon that isn't there: it's sent the files when it's back. */
  private void send(String method, String params) {
    if (!running()) return;
    messages.add("{\"jsonrpc\":\"2.0\",\"method\":\"" + method + "\",\"params\":" + params + "}");
  }

  /** The IDE is closing, or the plugin is going: send what's left, so its last typing counts. */
  @Override
  public void dispose() {
    Thread last;
    synchronized (this) {
      sendChanges();
      files.clear();
      if (!running()) return;
      messages.add(END);
      last = writer;
    }
    try {
      last.join(3000);
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
  }

  private static void write(LinkedBlockingQueue<String> messages) {
    Process process = null;
    try {
      // `hindsight-daemon connect` puts the daemon's full path beside the plugin's `lib`.
      Path lib = Path.of(PathManager.getJarPathForClass(Hindsight.class)).getParent();
      String daemon = Files.readString(lib.resolveSibling("daemon-path")).strip();
      process =
          new ProcessBuilder(daemon, "lsp")
              .redirectOutput(ProcessBuilder.Redirect.DISCARD)
              .redirectError(ProcessBuilder.Redirect.DISCARD)
              .start();
      String app = ApplicationNamesInfo.getInstance().getFullProductName();
      OutputStream out = process.getOutputStream();
      write(
          out,
          "{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{"
              + "\"processId\":" + ProcessHandle.current().pid()
              + ",\"clientInfo\":{\"name\":" + quote(app)
              + "},\"rootUri\":null,\"capabilities\":{}}}");
      for (String m = messages.take(); !m.equals(END); m = messages.take()) write(out, m);
      out.close();
      process.waitFor(2, TimeUnit.SECONDS);
    } catch (IOException | RuntimeException e) {
      // The daemon is missing or gone. Never disturb the IDE over it.
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    } finally {
      if (process != null && process.isAlive()) process.destroy();
    }
  }

  private static void write(OutputStream out, String message) throws IOException {
    byte[] body = message.getBytes(StandardCharsets.UTF_8);
    out.write(("Content-Length: " + body.length + "\r\n\r\n").getBytes(StandardCharsets.US_ASCII));
    out.write(body);
    out.flush();
  }

  /** A JSON string. */
  static String quote(CharSequence s) {
    StringBuilder b = new StringBuilder(s.length() + 16).append('"');
    for (int i = 0; i < s.length(); i++) {
      char c = s.charAt(i);
      // A half of a surrogate pair on its own can't be written as UTF-8.
      if (c == '"' || c == '\\') b.append('\\').append(c);
      else if (c == '\n') b.append("\\n");
      else if (c < ' ' || Character.isSurrogate(c)) b.append(String.format("\\u%04x", (int) c));
      else b.append(c);
    }
    return b.append('"').toString();
  }
}
