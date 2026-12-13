package dev.velmira.nativeapp;

import android.app.NativeActivity;
import android.app.Activity;
import android.content.ContentResolver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Color;
import android.net.Uri;
import android.media.AudioTrack;
import android.media.AudioFormat;
import android.media.AudioAttributes;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.text.InputFilter;
import android.text.InputType;
import android.util.Log;
import android.view.DisplayCutout;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import android.widget.EditText;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicReference;

public final class MainActivity extends NativeActivity {
    private static final int BOOK_REQUEST = 1024;
    private static final int EDIT_REQUEST = 1025;
    private static final String TAG = "Velmira";
    private static final int MAX_STEM_BYTES = 240;
    private static final long MIB = 1024L * 1024L;

    private final ExecutorService importWorker = Executors.newSingleThreadExecutor();

    // JNI invokes begin/take from the native thread. Activity callbacks run on the UI thread.
    private boolean importing;
    private boolean destroyed;
    private boolean handlesBack;
    private boolean readerBack;
    private File preparedBook;
    private String importResult;
    private final AtomicReference<String> textResult = new AtomicReference<>();
    private CountDownLatch decision;
    private String importPrompt;
    private boolean approved;
    // Keep notes, credentials and large model configurations out of Intent extras.
    private static EditRequest editing;
    private boolean lightTheme;
    private volatile long safeInsets;

    @Override
    public void onCreate(Bundle state) {
        Window window = getWindow();
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false);
        } else {
            window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
        window.setStatusBarColor(Color.TRANSPARENT);
        window.setNavigationBarColor(Color.TRANSPARENT);
        if (Build.VERSION.SDK_INT >= 28) {
            WindowManager.LayoutParams attributes = window.getAttributes();
            attributes.layoutInDisplayCutoutMode =
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            window.setAttributes(attributes);
            window.setNavigationBarDividerColor(Color.TRANSPARENT);
        }
        if (Build.VERSION.SDK_INT >= 29) {
            window.setStatusBarContrastEnforced(false);
            window.setNavigationBarContrastEnforced(false);
        }
        super.onCreate(state);
        View decor = window.getDecorView();
        decor.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
            @Override
            public WindowInsets onApplyWindowInsets(View view, WindowInsets insets) {
                updateSafeInsets(insets);
                return view.onApplyWindowInsets(insets);
            }
        });
        WindowInsets initial = decor.getRootWindowInsets();
        if (initial != null) {
            updateSafeInsets(initial);
        }
        decor.requestApplyInsets();
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT, new OnBackInvokedCallback() {
                    @Override
                    public void onBackInvoked() {
                        handleBack();
                    }
                });
        }
    }

    private void updateSafeInsets(WindowInsets insets) {
        int left, top, right, bottom;
        if (Build.VERSION.SDK_INT >= 30) {
            android.graphics.Insets safe = insets.getInsets(WindowInsets.Type.systemBars()
                | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
            left = safe.left;
            top = safe.top;
            right = safe.right;
            bottom = safe.bottom;
        } else {
            left = insets.getSystemWindowInsetLeft();
            top = insets.getSystemWindowInsetTop();
            right = insets.getSystemWindowInsetRight();
            bottom = insets.getSystemWindowInsetBottom();
            if (Build.VERSION.SDK_INT >= 28) {
                DisplayCutout cutout = insets.getDisplayCutout();
                if (cutout != null) {
                    left = Math.max(left, cutout.getSafeInsetLeft());
                    top = Math.max(top, cutout.getSafeInsetTop());
                    right = Math.max(right, cutout.getSafeInsetRight());
                    bottom = Math.max(bottom, cutout.getSafeInsetBottom());
                }
            }
        }
        // Publish all four physical-pixel insets together, including a valid all-zero result.
        safeInsets = Long.MIN_VALUE | (Math.min(bottom, 0x7fffL) << 48)
            | (Math.min(right, 0xffffL) << 32) | (Math.min(top, 0xffffL) << 16)
            | Math.min(left, 0xffffL);
    }

    public long getSafeInsets() {
        return safeInsets;
    }

    public void setDarkSystemBarIcons(boolean dark) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                lightTheme = dark;
                Window window = getWindow();
                if (Build.VERSION.SDK_INT >= 30) {
                    WindowInsetsController controller = window.getInsetsController();
                    if (controller != null) {
                        int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                            | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                        controller.setSystemBarsAppearance(dark ? mask : 0, mask);
                    }
                } else {
                    View decor = window.getDecorView();
                    int mask = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                    if (Build.VERSION.SDK_INT >= 26) {
                        mask |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                    }
                    int flags = decor.getSystemUiVisibility() & ~mask;
                    decor.setSystemUiVisibility(dark ? flags | mask : flags);
                }
            }
        });
    }

    public synchronized void setHandlesBack(boolean enabled) {
        handlesBack = enabled;
        if (!enabled) {
            readerBack = false;
        }
    }

    public synchronized boolean takeReaderBack() {
        boolean back = readerBack;
        readerBack = false;
        return back;
    }

    public void editField(String title, String value, int kind, int limit) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                showTextField(title, value, kind, limit);
            }
        });
    }

    private static final class EditRequest {
        final String title;
        final String value;
        final int kind;
        final int limit;
        final boolean light;
        String answer;
        EditRequest(String title, String value, int kind, int limit, boolean light) {
            this.title = title;
            this.value = value;
            this.kind = kind;
            this.limit = limit;
            this.light = light;
        }
    }

    private void showTextField(String title, String value, int kind, int limit) {
        if (isFinishing() || isDestroyed() || editing != null) {
            textResult.set("cancel");
            return;
        }
        editing = new EditRequest(title, value, kind, limit, lightTheme);
        try {
            startActivityForResult(new Intent(this, TextEditor.class), EDIT_REQUEST);
        } catch (RuntimeException e) {
            editing = null;
            textResult.set("cancel");
            Log.w(TAG, "Unable to open the text editor", e);
        }
    }

    // A dedicated, non-exported page lets Android own IME focus, composing text
    // and Back while keeping the native reader's input queue independent.
    public static final class TextEditor extends Activity {
        @Override
        protected void onCreate(Bundle state) {
            EditRequest request = editing;
            boolean light = request == null || request.light;
            setTheme(light ? android.R.style.Theme_Material_Light_NoActionBar
                : android.R.style.Theme_Material_NoActionBar);
            super.onCreate(state);
            if (request == null) {
                finish();
                return;
            }
            int bg = light ? 0xfff8f5ee : 0xff1b2221;
            int ink = light ? 0xff263b37 : 0xfff4eee2;
            int accent = light ? 0xff116954 : 0xff9adabf;
            int pad = Math.round(16 * getResources().getDisplayMetrics().density);
            LinearLayout page = new LinearLayout(this);
            page.setOrientation(LinearLayout.VERTICAL);
            page.setBackgroundColor(bg);
            page.setPadding(pad, pad, pad, pad);
            page.setFitsSystemWindows(true);
            if (request.kind == 2) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }

            LinearLayout header = new LinearLayout(this);
            header.setGravity(android.view.Gravity.CENTER_VERTICAL);
            Button back = new Button(this, null, android.R.attr.borderlessButtonStyle);
            back.setText("取消");
            back.setTextColor(ink);
            back.setOnClickListener(new View.OnClickListener() {
                @Override public void onClick(View view) { finish(); }
            });
            header.addView(back);
            TextView title = new TextView(this);
            title.setText(request.title);
            title.setTextColor(ink);
            title.setGravity(android.view.Gravity.CENTER);
            title.setTextSize(18);
            title.setSingleLine(true);
            title.setEllipsize(android.text.TextUtils.TruncateAt.END);
            header.addView(title, new LinearLayout.LayoutParams(0, -2, 1f));
            Button done = new Button(this, null, android.R.attr.borderlessButtonStyle);
            done.setText("确定");
            done.setTextColor(accent);
            header.addView(done);
            page.addView(header, new LinearLayout.LayoutParams(-1, -2));
            EditText field = new EditText(this);
            field.setSaveEnabled(false);
            field.setTextColor(ink);
            field.setTextSize(17);
            field.setSingleLine(request.kind != 3);
            int type = InputType.TYPE_CLASS_TEXT;
            if (request.kind == 1) {
                type |= InputType.TYPE_TEXT_VARIATION_URI;
            } else if (request.kind == 2) {
                type |= InputType.TYPE_TEXT_VARIATION_PASSWORD;
            } else if (request.kind == 3) {
                type |= InputType.TYPE_TEXT_FLAG_MULTI_LINE;
                field.setGravity(android.view.Gravity.TOP | android.view.Gravity.START);
            }
            field.setInputType(type);
            field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(request.limit)});
            field.setText(request.value);
            field.setSelection(field.length());
            field.setContentDescription(request.title);
            page.addView(field, new LinearLayout.LayoutParams(-1, request.kind == 3 ? -1 : -2));
            done.setOnClickListener(new View.OnClickListener() {
                @Override public void onClick(View view) {
                    request.answer = field.getText().toString();
                    setResult(RESULT_OK);
                    finish();
                }
            });
            setContentView(page);
            field.requestFocus();
        }
    }

    public String takeField() {
        return textResult.getAndSet(null);
    }

    public void copyReaderText(String text) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                ClipboardManager clipboard = getSystemService(ClipboardManager.class);
                if (clipboard != null) {
                    clipboard.setPrimaryClip(ClipData.newPlainText("Velmira", text));
                }
            }
        });
    }

    @Override
    public void onBackPressed() {
        handleBack();
    }

    private void handleBack() {
        synchronized (this) {
            if (handlesBack) {
                readerBack = true;
                return;
            }
        }
        // The native event loop belongs to this activity for the lifetime of the process.
        backgroundTask();
    }

    public void backgroundTask() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                moveTaskToBack(true);
            }
        });
    }

    private AudioTrack speech;
    private int speechId;

    public synchronized int startSpeech() {
        if (destroyed) return 0;
        stopSpeech(speechId);
        int min = AudioTrack.getMinBufferSize(24000, AudioFormat.CHANNEL_OUT_MONO,
            AudioFormat.ENCODING_PCM_16BIT);
        if (min <= 0) return 0;
        try {
            speech = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
                .setAudioFormat(new AudioFormat.Builder()
                    .setSampleRate(24000)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                .setBufferSizeInBytes(Math.max(min, 9600))
                .setTransferMode(AudioTrack.MODE_STREAM).build();
            speech.play();
            return ++speechId;
        } catch (RuntimeException e) {
            stopSpeech(speechId);
            return 0;
        }
    }

    public boolean writeSpeech(int id, byte[] pcm) {
        AudioTrack track;
        synchronized (this) {
            if (id != speechId || speech == null) return false;
            track = speech;
        }
        try {
            return track.write(pcm, 0, pcm.length, AudioTrack.WRITE_BLOCKING) == pcm.length;
        } catch (IllegalStateException e) {
            return false;
        }
    }

    public synchronized int speechPosition(int id) {
        return id == speechId && speech != null ? speech.getPlaybackHeadPosition() : Integer.MAX_VALUE;
    }

    public synchronized void stopSpeech(int id) {
        if (id != speechId || speech == null) return;
        if (speech.getState() == AudioTrack.STATE_INITIALIZED) {
            speech.pause();
            speech.flush();
        }
        speech.release();
        speech = null;
    }

    public void beginBookImport() {
        synchronized (this) {
            if (importing || destroyed) {
                return;
            }
            importing = true;
        }

        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                openDocumentPicker();
            }
        });
    }

    private void openDocumentPicker() {
        try {
            // Providers report some book formats under inconsistent MIME types.
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                .setType("*/*");
            startActivityForResult(picker, BOOK_REQUEST);
        } catch (RuntimeException exception) {
            Log.w(TAG, "Unable to open the document picker", exception);
            completeImport(null, "error\nUnable to open the Android document picker.");
        }
    }

    public synchronized String takeBookImport() {
        if (importPrompt != null) {
            String prompt = importPrompt;
            importPrompt = null;
            return "confirm\n" + prompt;
        }
        if (preparedBook == null && importResult == null) {
            return null;
        }
        String result = preparedBook == null ? importResult : "ok\n" + preparedBook.getAbsolutePath();
        preparedBook = null;
        importResult = null;
        importing = false;
        return result;
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == EDIT_REQUEST) {
            EditRequest request = editing;
            editing = null;
            textResult.set(resultCode == RESULT_OK && request != null && request.answer != null
                ? "ok\n" + request.answer : "cancel");
            return;
        }
        if (requestCode != BOOK_REQUEST) {
            return;
        }
        if (resultCode != RESULT_OK) {
            completeImport(null, "cancel");
            return;
        }
        Uri uri = data == null ? null : data.getData();
        if (uri == null) {
            completeImport(null, "error\nThe document picker returned no file.");
            return;
        }
        importWorker.execute(new Runnable() {
            @Override
            public void run() {
                importBook(uri);
            }
        });
    }

    private void importBook(Uri uri) {
        try {
            completeImport(copyBook(uri), null);
        } catch (ImportCancelled ignored) {
            completeImport(null, "cancel");
        } catch (IOException | RuntimeException exception) {
            Log.w(TAG, "Unable to read the selected book", exception);
            String message = exception.getMessage();
            completeImport(null, "error\n" + (message == null ? "Unable to read the selected file." : message));
        }
    }

    @Override
    protected void onDestroy() {
        editing = null;
        File unclaimedBook;
        synchronized (this) {
            destroyed = true;
            stopSpeech(speechId);
            unclaimedBook = preparedBook;
            preparedBook = null;
        }
        importWorker.shutdownNow();
        removeCopy(unclaimedBook);
        super.onDestroy();
    }

    private synchronized void completeImport(File file, String result) {
        if (!importing || destroyed) {
            removeCopy(file);
            return;
        }
        preparedBook = file;
        importResult = result;
    }

    private static final class ImportCancelled extends IOException {
        private static final long serialVersionUID = 1L;
    }

    public synchronized void decideBookImport(boolean accept) {
        if (decision == null) {
            return;
        }
        approved = accept;
        decision.countDown();
        decision = null;
    }

    private void confirmLargeText(String name, long bytes) throws IOException {
        CountDownLatch pending = new CountDownLatch(1);
        synchronized (this) {
            if (destroyed) {
                throw new ImportCancelled();
            }
            decision = pending;
            approved = false;
            String size = bytes < 0 ? "文件大小未知" :
                String.format(Locale.ROOT, "%.1f MiB", (double) bytes / MIB);
            importPrompt = (name == null ? "TXT" : name) + " · " + size;
        }
        // Rust renders the confirmation as a normal page. Only this worker
        // waits. Activity destruction interrupts it and removes any partial copy.
        try {
            pending.await();
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            throw new ImportCancelled();
        }
        if (!approved) {
            throw new ImportCancelled();
        }
    }

    private static long documentSize(ContentResolver resolver, Uri uri) {
        try (Cursor cursor = resolver.query(uri, new String[]{OpenableColumns.SIZE}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) {
                return cursor.getLong(0);
            }
        } catch (IllegalArgumentException | UnsupportedOperationException ignored) {
            // A document provider can omit the file size.
        }
        return -1;
    }

    private File copyBook(Uri uri) throws IOException {
        ContentResolver resolver = getContentResolver();
        String displayName = displayName(resolver, uri);
        if (displayName == null) {
            String segment = uri.getLastPathSegment();
            displayName = segment == null ? null : segment.substring(segment.lastIndexOf('/') + 1);
        }
        String extension = extensionFromName(displayName);
        String stem = displayName;
        if (extension == null) {
            extension = extensionFromMimeType(resolver.getType(uri));
            if (extension == null) {
                throw new IOException("Select a TXT, EPUB, FB2, or CBZ file.");
            }
        } else {
            stem = displayName.substring(0, displayName.length() - extension.length() - 1);
        }
        boolean text = extension.equals("txt");
        boolean confirmed = false;
        if (text) {
            long size = documentSize(resolver, uri);
            if (size < 0 || size >= 64 * MIB) {
                confirmLargeText(displayName, size);
                confirmed = true;
            }
        }
        long limitMiB = extension.equals("fb2") ? 64 : 512;

        File inbox = new File(getCacheDir(), "book-imports");
        if (!inbox.mkdirs() && !inbox.isDirectory()) {
            throw new IOException("Unable to open the book import cache.");
        }
        File directory = new File(inbox, UUID.randomUUID().toString());
        if (!directory.mkdir()) {
            throw new IOException("Unable to create a temporary book directory.");
        }
        File file = new File(directory, safeStem(stem) + "." + extension);
        boolean copied = false;
        try {
            try (InputStream input = resolver.openInputStream(uri)) {
                if (input == null) {
                    throw new IOException("The document provider could not open the selected file.");
                }
                try (FileOutputStream output = new FileOutputStream(file)) {
                    byte[] buffer = new byte[64 * 1024];
                    long total = 0;
                    while (!Thread.currentThread().isInterrupted()) {
                        int count = input.read(buffer);
                        if (count == -1) {
                            break;
                        }
                        total += count;
                        if (text && !confirmed && total >= 64 * MIB) {
                            confirmLargeText(displayName, total);
                            confirmed = true;
                        }
                        if (!text && total > limitMiB * MIB) {
                            throw new IOException("The selected file exceeds the " + limitMiB + " MiB limit.");
                        }
                        output.write(buffer, 0, count);
                    }
                    if (Thread.currentThread().isInterrupted()) {
                        throw new IOException("The book import was interrupted.");
                    }
                }
            }
            copied = true;
            return file;
        } finally {
            if (!copied) {
                removeCopy(file);
            }
        }
    }

    private static String displayName(ContentResolver resolver, Uri uri) {
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor cursor = resolver.query(uri, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (index >= 0) {
                    return cursor.getString(index);
                }
            }
        } catch (IllegalArgumentException | UnsupportedOperationException exception) {
            Log.d(TAG, "The document provider omitted the filename", exception);
        }
        return null;
    }

    private static String extensionFromName(String name) {
        if (name != null) {
            String lower = name.toLowerCase(Locale.ROOT);
            for (String extension : new String[]{"txt", "epub", "fb2", "cbz"}) {
                if (lower.endsWith("." + extension)) {
                    return extension;
                }
            }
        }
        return null;
    }

    private static String extensionFromMimeType(String mimeType) {
        if (mimeType == null) {
            return null;
        }
        switch (mimeType.toLowerCase(Locale.ROOT)) {
            case "text/plain": return "txt";
            case "application/epub+zip": return "epub";
            case "application/fb2":
            case "application/x-fictionbook+xml": return "fb2";
            case "application/vnd.comicbook+zip":
            case "application/x-cbz": return "cbz";
            default: return null;
        }
    }

    private static String safeStem(String name) {
        if (name == null || name.trim().isEmpty()) {
            return "Book";
        }
        String stem = name.trim().replace('/', '_').replace('\\', '_').replaceAll("\\p{Cntrl}", "_");
        byte[] utf8 = stem.getBytes(StandardCharsets.UTF_8);
        if (utf8.length <= MAX_STEM_BYTES) {
            return stem;
        }
        int end = MAX_STEM_BYTES;
        while ((utf8[end] & 0xc0) == 0x80) {
            end--;
        }
        return new String(utf8, 0, end, StandardCharsets.UTF_8);
    }

    private static void removeCopy(File file) {
        if (file != null) {
            file.delete();
            file.getParentFile().delete();
        }
    }
}
