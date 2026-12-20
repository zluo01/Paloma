import static org.junit.jupiter.api.Assertions.assertEquals;

import com.github.zluo01.paloma.proto.v1.ChatRequest;
import com.github.zluo01.paloma.proto.v1.ChatRequestMessage;
import com.github.zluo01.paloma.proto.v1.ConversationItem;
import com.github.zluo01.paloma.proto.v1.ConversationItem.ItemCase;
import com.github.zluo01.paloma.proto.v1.ConversationMessage;
import com.github.zluo01.paloma.proto.v1.MessageContentItem;
import com.github.zluo01.paloma.proto.v1.ToolDefinition;
import helper.Fixtures;
import helpers.DeepSeekModels;
import io.vertx.core.json.JsonObject;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.Test;

class DeepSeekCodecTest {

  @Test
  void textResponse() throws IOException {
    assertRequest(Fixtures.history(Fixtures.RESPONSE), "request.json");
  }

  @Test
  void toolCallResponse() throws IOException {
    assertRequest(Fixtures.history(Fixtures.RESPONSE_W_TOOLCALL), "request_w_toolcall.json");
  }

  @Test
  void multiToolCallResponse() throws IOException {
    assertRequest(
        Fixtures.history(Fixtures.RESPONSE_W_MULTI_TOOLCALLS), "request_w_multi_toolcalls.json");
  }

  @Test
  void toolCallWithoutText() throws IOException {
    assertRequest(
        without(Fixtures.history(Fixtures.RESPONSE_W_TOOLCALL), ItemCase.MESSAGE),
        "request_w_toolcall_no_text.json");
  }

  @Test
  void toolCallInLaterTurn() throws IOException {
    final var history = new ArrayList<>(Fixtures.history(Fixtures.RESPONSE));
    history.addAll(without(Fixtures.history(Fixtures.RESPONSE_W_TOOLCALL), ItemCase.MESSAGE));

    assertRequest(history, "request_w_toolcall_in_later_turn.json");
  }

  @Test
  void toolCallsAfterToolResult() throws IOException {
    final var history = new ArrayList<>(Fixtures.history(Fixtures.RESPONSE_W_TOOLCALL));
    history.addAll(
        without(
            Fixtures.history(Fixtures.RESPONSE_W_MULTI_TOOLCALLS),
            ItemCase.USER_PROMPT,
            ItemCase.MESSAGE));

    assertRequest(history, "request_w_toolcalls_after_result.json");
  }

  @Test
  void blankMessageIsSkipped() throws IOException {
    final var blank =
        ChatRequestMessage.newBuilder()
            .setItem(
                ConversationItem.newBuilder()
                    .setMessage(
                        ConversationMessage.newBuilder()
                            .addMessage(MessageContentItem.newBuilder().setContent(" "))))
            .build();
    final var history = new ArrayList<ChatRequestMessage>();
    for (final ChatRequestMessage message :
        without(Fixtures.history(Fixtures.RESPONSE_W_TOOLCALL), ItemCase.MESSAGE)) {
      history.add(blank);
      history.add(message);
    }

    assertRequest(history, "request_w_toolcall_no_text.json");
  }

  private static List<ChatRequestMessage> without(
      final List<ChatRequestMessage> history, final ItemCase... dropped) {
    return history.stream()
        .filter(message -> !List.of(dropped).contains(message.getItem().getItemCase()))
        .toList();
  }

  private static void assertRequest(final List<ChatRequestMessage> history, final String expected)
      throws IOException {
    final var request =
        ChatRequest.newBuilder()
            .setInstruction("instruction")
            .setModel("deepseek-v4-pro")
            .setEffort("high")
            .addTools(
                ToolDefinition.newBuilder()
                    .setName("lookup")
                    .setDescription("Looks something up.")
                    .setParameters("{\"type\":\"object\"}"))
            .addAllMessages(history)
            .build();

    final var body =
        JsonObject.mapFrom(DeepSeekCodec.buildRequestBody(request, new DeepSeekModels()));
    body.getJsonArray("messages").getJsonObject(1).put("content", "<environment_context/>");

    assertEquals(new JsonObject(Fixtures.raw(expected)), body);
  }
}
