package helper;

import com.github.zluo01.paloma.proto.v1.ChatRequestMessage;
import com.github.zluo01.paloma.proto.v1.ConversationItem;
import com.github.zluo01.paloma.proto.v1.ConversationMessage;
import com.github.zluo01.paloma.proto.v1.MessageContentItem;
import com.github.zluo01.paloma.proto.v1.ToolCall;
import com.github.zluo01.paloma.proto.v1.ToolResult;
import com.github.zluo01.paloma.proto.v1.UserPrompt;
import constants.Constants;
import io.vertx.core.buffer.Buffer;
import io.vertx.core.json.JsonObject;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

public final class Fixtures {
  public static final String RESPONSE = "response";
  public static final String RESPONSE_W_TOOLCALL = "response_w_toolcall";
  public static final String RESPONSE_W_MULTI_TOOLCALLS = "response_w_multi_toolcalls";

  private static final String DATA_PREFIX = "data:";
  private static final String DONE_SIGNAL = "[DONE]";

  private Fixtures() {}

  public static List<JsonObject> chunks(final String name) throws IOException {
    return lines(name).stream()
        .filter(line -> line.startsWith(DATA_PREFIX))
        .map(line -> line.substring(DATA_PREFIX.length()).strip())
        .filter(payload -> !payload.equals(DONE_SIGNAL))
        .map(JsonObject::new)
        .toList();
  }

  private static List<String> lines(final String name) throws IOException {
    try (var reader =
        new BufferedReader(
            new InputStreamReader(
                Objects.requireNonNull(Fixtures.class.getResourceAsStream("/fixtures/" + name)),
                StandardCharsets.UTF_8))) {
      return reader.lines().toList();
    }
  }

  public static Buffer raw(final String name) throws IOException {
    try (var in = Objects.requireNonNull(Fixtures.class.getResourceAsStream("/fixtures/" + name))) {
      return Buffer.buffer(in.readAllBytes());
    }
  }

  public static List<JsonObject> deltas(final String name) throws IOException {
    return chunks(name).stream()
        .map(chunk -> chunk.getJsonArray("choices").getJsonObject(0).getJsonObject("delta"))
        .toList();
  }

  public static List<ChatRequestMessage> history(final String name) throws IOException {
    final var text = new StringBuilder();
    final var calls = new ArrayList<ToolCall.Builder>();
    for (final JsonObject delta : deltas(name)) {
      if (delta.getString("content") != null) {
        text.append(delta.getString("content"));
      }
      if (delta.getJsonArray("tool_calls") != null) {
        final var call = delta.getJsonArray("tool_calls").getJsonObject(0);
        final var function = call.getJsonObject("function");
        if (call.getString("id") != null) {
          calls.add(
              ToolCall.newBuilder()
                  .setCallId(call.getString("id"))
                  .setName(function.getString("name")));
        }
        final var current = calls.getLast();
        current.setArguments(current.getArguments() + function.getString("arguments"));
      }
    }

    final var items = new ArrayList<ConversationItem.Builder>();
    items.add(
        ConversationItem.newBuilder().setUserPrompt(UserPrompt.newBuilder().setPrompt("prompt")));
    items.add(
        ConversationItem.newBuilder()
            .setMessage(
                ConversationMessage.newBuilder()
                    .addMessage(MessageContentItem.newBuilder().setContent(text.toString()))));
    calls.forEach(call -> items.add(ConversationItem.newBuilder().setToolCall(call)));
    calls.forEach(call ->
        items.add(
            ConversationItem.newBuilder()
                .setToolResult(
                    ToolResult.newBuilder()
                        .setCallId(call.getCallId())
                        .setName(call.getName())
                        .setOutput("result of " + call.getCallId()))));

    return items.stream()
        .map(item ->
            ChatRequestMessage.newBuilder()
                .setProviderId(Constants.PROVIDER_ID)
                .setBackendId(Constants.BACKEND_ID)
                .setItem(item)
                .build())
        .toList();
  }
}
