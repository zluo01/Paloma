package entities;

import com.github.zluo01.paloma.proto.v1.UserPrompt;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = UserPromptMessage.Serializer.class)
public record UserPromptMessage(List<PromptMessage> contents) implements Message {

  public static UserPromptMessage from(final UserPrompt prompt, final boolean supportImage) {
    if (prompt.getContentCount() > 0 && !supportImage) {
      throw new IllegalArgumentException("Model does not support images.");
    }

    final List<PromptMessage> contents = new ArrayList<>();
    contents.add(new TextPromptMessage(prompt.getPrompt()));

    prompt
        .getContentList()
        .forEach(content -> {
          if (content.hasImage()) {
            final var image = content.getImage();
            final String url =
                "data:"
                    + image.getMediaType()
                    + ";base64,"
                    + Base64.getEncoder().encodeToString(image.getData().toByteArray());
            contents.add(new ImagePromptMessage(url));
          }
        });
    return new UserPromptMessage(contents);
  }

  private interface PromptMessage {}

  private record TextPromptMessage(String content) implements PromptMessage {}

  private record ImagePromptMessage(String content) implements PromptMessage {}

  static final class Serializer extends StdSerializer<UserPromptMessage> {

    Serializer() {
      super(UserPromptMessage.class);
    }

    @Override
    public void serialize(
        final UserPromptMessage value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      gen.writeStringProperty("role", "user");
      gen.writeArrayPropertyStart("content");
      for (final PromptMessage content : value.contents()) {
        if (content instanceof TextPromptMessage(String prompt)) {
          gen.writeStartObject();
          gen.writeStringProperty("type", "text");
          gen.writeStringProperty("text", prompt);
          gen.writeEndObject();
        } else if (content instanceof ImagePromptMessage(String url)) {
          gen.writeStartObject();
          gen.writeStringProperty("type", "image_url");
          gen.writeObjectPropertyStart("image_url");
          gen.writeStringProperty("url", url);
          gen.writeEndObject();
          gen.writeEndObject();
        } else {
          throw new IllegalStateException(
              "unsupported prompt content: " + content.getClass().getName());
        }
      }
      gen.writeEndArray();
      gen.writeEndObject();
    }
  }
}
