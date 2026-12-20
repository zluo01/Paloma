package entities;

import java.util.List;
import java.util.Objects;
import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = RequestBody.Serializer.class)
public record RequestBody(
    String instruction,
    String environmentContext,
    String model,
    List<Message> messages,
    String reasoningEffort,
    List<ToolMessage> tools) {

  public RequestBody {
    if (instruction == null || instruction.isBlank()) {
      throw new IllegalArgumentException("instruction is required.");
    }
    if (environmentContext == null || environmentContext.isBlank()) {
      throw new IllegalArgumentException("environmentContext is required.");
    }
    if (model == null || model.isBlank()) {
      throw new IllegalArgumentException("model is required.");
    }
    Objects.requireNonNull(messages, "messages is required.");
    Objects.requireNonNull(tools, "tools is required.");
  }

  public static Builder builder() {
    return new Builder();
  }

  public static final class Builder {
    private String instruction;
    private String environmentContext;
    private String model;
    private List<Message> messages = List.of();
    private String reasoningEffort;
    private List<ToolMessage> tools = List.of();

    private Builder() {}

    public Builder instruction(final String instruction) {
      this.instruction = instruction;
      return this;
    }

    public Builder environmentContext(final String environmentContext) {
      this.environmentContext = environmentContext;
      return this;
    }

    public Builder model(final String model) {
      this.model = model;
      return this;
    }

    public Builder messages(final List<Message> messages) {
      this.messages = messages;
      return this;
    }

    public Builder reasoningEffort(final String reasoningEffort) {
      this.reasoningEffort = reasoningEffort;
      return this;
    }

    public Builder tools(final List<ToolMessage> tools) {
      this.tools = tools;
      return this;
    }

    public RequestBody build() {
      return new RequestBody(
          instruction, environmentContext, model, messages, reasoningEffort, tools);
    }
  }

  static final class Serializer extends StdSerializer<RequestBody> {

    Serializer() {
      super(RequestBody.class);
    }

    @Override
    public void serialize(
        final RequestBody value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      gen.writeStringProperty("model", value.model());

      gen.writeArrayPropertyStart("messages");
      gen.writeStartObject();
      gen.writeStringProperty("role", "system");
      gen.writeStringProperty("content", value.instruction());
      gen.writeEndObject();
      gen.writeStartObject();
      gen.writeStringProperty("role", "system");
      gen.writeStringProperty("content", value.environmentContext());
      gen.writeEndObject();
      for (final Message message : value.messages()) {
        gen.writePOJO(message);
      }
      gen.writeEndArray();

      gen.writeBooleanProperty("stream", true);

      gen.writeObjectPropertyStart("thinking");
      gen.writeStringProperty("type", "enabled");
      gen.writeEndObject();

      if (value.reasoningEffort() != null && !value.reasoningEffort().isBlank()) {
        gen.writeStringProperty("reasoning_effort", value.reasoningEffort());
      }

      if (!value.tools().isEmpty()) {
        gen.writePOJOProperty("tools", value.tools());
      }

      gen.writeEndObject();
    }
  }
}
