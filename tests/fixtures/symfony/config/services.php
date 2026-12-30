<?php

use Fixture\Alternate;
use Fixture\ConfiguredOperation;
use Fixture\ConflictingOperation;
use Fixture\ConflictingDispatch;
use Fixture\EventClassListener;
use Fixture\AutoHandler;
use Fixture\JobMessage;
use Fixture\JobHandler;
use Fixture\Publisher;
use Fixture\Inherited;
use Fixture\InlineOperation;
use Fixture\Listener;
use Fixture\OperationHolder;
use Fixture\WiredOperation;
use Fixture\WiredDispatch;
use Fixture\Processor;
use Fixture\Store;
use Fixture\WorkflowListener;
use Symfony\Component\DependencyInjection\Loader\Configurator\ContainerConfigurator;
use Symfony\Component\EventDispatcher\EventDispatcher;
use function Symfony\Component\DependencyInjection\Loader\Configurator\inline_service;
use function Symfony\Component\DependencyInjection\Loader\Configurator\service;

return static function (ContainerConfigurator $container): void {
    $container->extension('framework', [
        'http_method_override' => false,
        'messenger' => [
            'default_bus' => 'command.bus',
            'buses' => ['command.bus' => [], 'query.bus' => []],
            'transports' => ['async' => 'in-memory://', 'override_only' => 'in-memory://'],
            'routing' => [JobMessage::class => 'async'],
        ],
        'workflows' => [
            'article' => [
                'type' => 'workflow',
                'supports' => [\stdClass::class],
                'places' => ['draft', 'published'],
                'transitions' => ['publish' => ['from' => 'draft', 'to' => 'published']],
            ],
            'order.return' => [
                'type' => 'state_machine',
                'supports' => [\stdClass::class],
                'places' => ['open', 'closed'],
                'transitions' => ['close.now' => ['from' => 'open', 'to' => 'closed']],
            ],
        ],
    ]);
    // The project roots lie inside the default one, so their templates are loaded through both.
    // A name in two roots of a namespace opens the file in the first one.
    $container->extension('twig', [
        'form_themes' => ['form/theme.html.twig'],
        'paths' => [
            '%kernel.project_dir%/templates/shared' => 'shared',
            '%kernel.project_dir%/templates/theme' => 'shared',
            '%kernel.project_dir%/templates/email' => 'email',
            '%kernel.project_dir%/vendor/symfony/twig-bridge/Resources/views/Email' => 'email',
        ],
    ]);
    $services = $container->services();
    // Symfony decorates every workflow in dev when this service exists. The fixture omits the Stopwatch component.
    $services->set('debug.stopwatch', \stdClass::class);
    $services->set(AutoHandler::class)->autoconfigure();
    $services->set('fixture.handler', JobHandler::class)->tag('messenger.message_handler', [
        'bus' => 'command.bus',
        'method' => 'run',
        'from_transport' => 'async',
        'priority' => 7,
    ]);
    $services->set(Publisher::class)
        ->args([service('messenger.default_bus'), service('query.bus')])
        ->public();
    $services->set('.fixture.store', Store::class)->public();
    $services->set('fixture.visible_store', Store::class)->public();
    $services->set('.fixture.store.second', Store::class)->public();
    $services->alias('.fixture.store.alias', '.fixture.store')->public();
    $services->set('.fixture.processor', Processor::class)
        ->args([['nested' => ['store' => service('.fixture.store')], 'scalar' => '.fixture.store.second']])
        ->public();
    $services->set('fixture.factory_product', Store::class)
        ->factory([service('.fixture.store'), 'create'])
        ->public();
    $services->set('fixture.inherited', Inherited::class)->public();
    $services->set('fixture.alternate', Alternate::class)->public();
    $services->alias('fixture.operation_alias', 'fixture.inherited')->public();
    $services->set('fixture.wired', WiredOperation::class)->args([service('fixture.operation_alias')])->public();
    $services->set('.fixture.wired_second', WiredOperation::class)->args([service('fixture.inherited')])->public();
    $services->set('fixture.conflict', ConflictingOperation::class)->args([service('fixture.inherited')])->public();
    $services->set('.fixture.conflict_second', ConflictingOperation::class)->args([service('fixture.alternate')])->public();
    $services->set('fixture.configured', ConfiguredOperation::class)->args([service('fixture.inherited')])->public();
    $services->set('.fixture.configured_second', ConfiguredOperation::class)
        ->args([service('fixture.inherited')])->call('configure')->public();
    $services->set('fixture.inline', InlineOperation::class)->args([service('fixture.inherited')])->public();
    $services->set('fixture.holder', OperationHolder::class)->args([[
        'nested' => [inline_service(InlineOperation::class)->args([service('fixture.alternate')])],
    ]])->public();
    $services->alias('fixture.default_dispatcher', 'event_dispatcher')->public();
    $services->set('fixture.separate_dispatcher', EventDispatcher::class)
        ->tag('event_dispatcher.dispatcher', ['name' => 'fixture.separate_dispatcher'])
        ->public();
    $services->set('fixture.wired_dispatch', WiredDispatch::class)
        ->args([service('fixture.default_dispatcher'), service('fixture.separate_dispatcher'), '42', 10])->public();
    $services->set('fixture.conflicting_dispatch', ConflictingDispatch::class)
        ->args([service('event_dispatcher')])->public();
    $services->set('.fixture.conflicting_dispatch', ConflictingDispatch::class)
        ->args([service('fixture.separate_dispatcher')])->public();
    $services->set('fixture.listener', Listener::class)->tag('kernel.event_subscriber')->public();
    $services->set('fixture.separate_listener', Listener::class)
        ->tag('kernel.event_listener', [
            'event' => 'fixture.named',
            'method' => 'onEvent',
            'priority' => 37,
            'dispatcher' => 'fixture.separate_dispatcher',
        ])->public();
    $services->set('fixture.workflow_listener', WorkflowListener::class)
        ->tag('kernel.event_subscriber')
        ->tag('kernel.event_listener', [
            'event' => 'workflow.invoice.leave',
            'method' => 'onSeparate',
            'dispatcher' => 'fixture.separate_dispatcher',
        ]);
    $services->set('fixture.event_class_listener', EventClassListener::class)->tag('kernel.event_subscriber');
};
