package com.hackclub.hindsight;

import com.intellij.openapi.Disposable;
import com.intellij.openapi.application.ApplicationManager;
import com.intellij.openapi.application.ApplicationNamesInfo;
import com.intellij.openapi.application.PathManager;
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
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * Tells the Hindsight daemon about each change to a file open in the editor, over the Language
 * Server Protocol. The daemon decides what counts as typing and keeps only counts.
 *
 * <p>Everything but the writing itself happens on the IDE's UI thread, where documents change.
 */
public final class Hindsight implements Disposable {
  /** Ends the writer: what's queued before it is still sent. */
  private static final String END = "";

  private final Map<Document, OpenFile> files = new HashMap<>();
  private final LinkedBlockingQueue<String> messages = new LinkedBlockingQueue<>();
  private Thread writer;

  static Hindsight get() {
    return ApplicationManager.getApplication().getService(Hindsight.class);
  }

  /** One file in at least one editor. */
  private final class OpenFile implements DocumentListener, Disposable {
    final String uri;
    int editors = 1;

    /** While the IDE reads the file from disk again: nobody typed that. */
    boolean reloading;

    OpenFile(String uri) {
      this.uri = uri;
    }

    /** Its listener goes with it. */
    @Override
    public void dispose() {}

    /** Before, because the range is where the text was. */
    @Override
    public void beforeDocumentChange(DocumentEvent e) {
      if (reloading) return;
      Document d = e.getDocument();
      send(
          "textDocument/didChange",
          "{\"textDocument\":{\"uri\":" + quote(uri) + ",\"version\":0},\"contentChanges\":[{"
              + "\"range\":{\"start\":" + position(d, e.getOffset())
              + ",\"end\":" + position(d, e.getOffset() + e.getOldLength()) + "},"
              + "\"text\":" + quote(e.getNewFragment()) + "}]}");
    }
  }

  void editorOpened(Document document) {
    OpenFile open = files.get(document);
    if (open != null) {
      open.editors++;
      return;
    }
    VirtualFile file = FileDocumentManager.getInstance().getFile(document);
    // Consoles, diffs and the commit message have a document too, but no file on disk.
    if (file == null || !file.isInLocalFileSystem() || file.getPath().contains("/.git/")) return;
    open = new OpenFile(Path.of(file.getPath()).toUri().toASCIIString());
    files.put(document, open);
    Disposer.register(this, open);
    document.addDocumentListener(open, open);
    didOpen(open, document);
  }

  void editorClosed(Document document) {
    OpenFile open = files.get(document);
    if (open == null || --open.editors > 0) return;
    files.remove(document);
    Disposer.dispose(open);
    send("textDocument/didClose", textDocument(open));
  }

  void saving(Document document) {
    OpenFile open = files.get(document);
    if (open != null) send("textDocument/didSave", textDocument(open));
  }

  void reloading(Document document) {
    OpenFile open = files.get(document);
    if (open == null) return;
    open.reloading = true;
    send("textDocument/didClose", textDocument(open));
  }

  void reloaded(Document document) {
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

  private void send(String method, String params) {
    if (writer == null) {
      writer = new Thread(this::write, "Hindsight");
      writer.setDaemon(true);
      writer.start();
    }
    messages.add("{\"jsonrpc\":\"2.0\",\"method\":\"" + method + "\",\"params\":" + params + "}");
  }

  /** The IDE is closing, or the plugin is going: send what's left, so its last typing counts. */
  @Override
  public void dispose() {
    files.clear();
    if (writer == null) return;
    messages.add(END);
    try {
      writer.join(3000);
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
  }

  private void write() {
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
